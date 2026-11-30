use crate::verify_runner::{counterfactual, parallel_mutations};
use crate::{
    checked,
    domain::mutate::{self, MutationOutcome},
    report::{Finding, Notice, Principle},
    Config, Path, PathBuf, Process, Report, Scope,
};
use std::{fs, io, process::Output, time::Instant};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> io::Result<Self> {
        for index in 0..1024 {
            let path = std::env::temp_dir().join(format!("fplint-verify-{}-{index}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no free mutation directory"))
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("{}: {e}", self.0.display());
        }
    }
}
fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == ".git" || entry.file_name() == "target" {
            continue;
        }
        let ty = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if ty.is_dir() {
            fs::create_dir(&dest)?;
            copy_dir(&entry.path(), &dest)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), dest)?;
        } else {
            return Err(io::Error::other(format!(
                "cannot isolate {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}
pub(super) fn test(cwd: &Path, root: &Path, cli: &Config, args: &[&str]) -> Result<Output, String> {
    let target = root.join("target");
    Process::new("timeout")
        .args(["-k", "3s", "60s", "cargo", "test", "--quiet"])
        .args(&cli.cargo_args)
        .args((!args.is_empty() && cli.cargo_args.is_empty()).then_some("--tests"))
        .args(args)
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_BUILD_BUILD_DIR", &target)
        .env("CARGO_TERM_COLOR", "never")
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("cargo test: {e}"))
}
pub(super) fn outcome(out: &Output) -> Result<MutationOutcome, String> {
    if out.status.success() {
        return Ok(MutationOutcome::Survived);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    if out.status.code() == Some(124) {
        return Ok(MutationOutcome::TimedOut);
    }
    if err.contains("test failed, to rerun") || err.contains("doctest failed") {
        return Ok(MutationOutcome::Killed);
    }
    if err.contains("could not compile") {
        return Ok(MutationOutcome::Uncompilable);
    }
    Err(crate::failure(out))
}
pub(super) fn install_prior(dir: &Path, r: &Report) -> io::Result<()> {
    for (name, prior) in &r.prior_sources {
        let path = dir.join(name);
        if let Some(src) = prior {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, src)?;
        } else if path.try_exists()? {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

pub(super) fn clone_seed(seed: &Path, dest: &Path) -> Result<(), String> {
    checked(
        Process::new("cp")
            .args(["-a", "--reflink=auto", "--"])
            .arg(seed)
            .arg(dest),
    )?;
    Ok(())
}
pub fn run(cli: &Config, root: &Path, cwd: &Path, r: &mut Report) -> Result<(), String> {
    let started = Instant::now();
    let mut mutants = Vec::new();
    for (file, lines) in &r.changed_lines {
        if lines.is_empty() {
            continue;
        }
        let path = cwd.join(file);
        let src = if cli.scope == Scope::Staged {
            checked(Process::new("git").arg("show").arg(format!(":./{file}")))?
        } else {
            fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?
        };
        mutants.extend(mutate::generate_mutants(file, &src, lines));
    }
    if mutants.is_empty() && r.regression_tests.is_empty() && !cli.flags.contains(&crate::Flag::Mutate) {
        r.notices.push(Notice {
            file: "verify".into(),
            message: "0 mutation candidates, 0 changed regression tests".into(),
        });
        return Ok(());
    }
    if cli.cargo_args.iter().any(|s| {
        s.starts_with("--target-dir")
            || Path::new(s).is_absolute()
            || s.contains("..")
            || s.starts_with("--manifest-path=")
                && Path::new(s.trim_start_matches("--manifest-path=")).is_absolute()
    }) {
        return Err("verify requires Cargo paths inside the copied workspace".into());
    }
    let sandbox = Sandbox::new().map_err(|e| e.to_string())?;
    let temp = &sandbox.0;
    if temp.starts_with(root) {
        return Err("temporary directory is inside workspace".into());
    }
    let seed = temp.join("seed");
    let project = seed.join("project");
    fs::create_dir_all(&project).map_err(|e| e.to_string())?;
    if cli.scope == Scope::Staged {
        copy_index(root, &project)?;
    } else {
        copy_dir(root, &project).map_err(|e| format!("copy workspace: {e}"))?;
    }
    let relative = Path::new("project").join(cwd.strip_prefix(root).map_err(|e| e.to_string())?);
    let dir = seed.join(&relative);
    r.verify_cargo = Some("failed".into());
    let baseline = test(&dir, &seed, cli, &[])?;
    if !baseline.status.success() {
        return Err(format!("baseline cargo test: {}", crate::failure(&baseline)));
    }
    let focused = counterfactual(&dir, &seed, cli, r)?;
    let results = parallel_mutations(&seed, &relative, cli, &mutants, &focused)?;
    let score = mutate::summarize_mutations(results);
    r.notices.push(Notice {
        file: "verify".into(),
        message: format!(
            "{} mutants ({} killed, {} survived, {:.1}% survival, {} uncompilable, {} timed out) in {:.2}s",
            score.total,
            score.killed,
            score.survived,
            score.survival_rate_pct,
            score.uncompilable,
            score.timed_out,
            started.elapsed().as_secs_f64()
        ),
    });
    for m in score.surviving_mutants {
        let mut finding = Finding::source(
            &m.file,
            m.line,
            Principle::P1,
            "survived-mutant",
            m.render_survivor(),
            &[],
        );
        finding.stable_id = crate::report::stable_id(&finding.rule, &m.file, &m.id);
        r.findings.push(finding);
    }
    if score.timed_out + score.uncompilable > 0 {
        return Err("incomplete mutation run".into());
    }
    r.verify_cargo = Some("ok".into());
    Ok(())
}

fn copy_index(root: &Path, temp: &Path) -> Result<(), String> {
    let entries = checked(
        Process::new("git")
            .current_dir(root)
            .args(["ls-files", "--stage", "-z", "--", "."]),
    )?;
    for entry in entries.split_terminator('\0') {
        let (header, name) = entry.split_once('\t').ok_or("invalid index entry")?;
        let mut fields = header.split_whitespace();
        let mode = fields.next();
        let blob = fields.next().ok_or("missing blob")?;
        if !matches!(mode, Some("100644" | "100755")) || fields.next() != Some("0") {
            return Err(format!("unsupported index entry: {name}"));
        }
        let path = temp.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let dst = fs::File::create_new(&path).map_err(|e| e.to_string())?;
        let status = Process::new("git")
            .current_dir(root)
            .args(["cat-file", "blob", blob])
            .stdout(dst)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("cannot copy index blob for {name}"));
        }
        #[cfg(unix)]
        if mode == Some("100755") {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
