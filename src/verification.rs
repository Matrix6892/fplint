use crate::{
    checked,
    domain::mutate::{self, MutationOutcome, TestRun},
    report::{Finding, Notice, Principle},
    Config, Path, PathBuf, Process, Report, Scope,
};
use std::{fs, io, process::Output};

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
fn test(cwd: &Path, root: &Path, cli: &Config) -> Result<Output, String> {
    Process::new("timeout")
        .args(["-k", "3s", "60s", "cargo", "test", "--quiet"])
        .args(&cli.cargo_args)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("cargo test: {e}"))
}
fn outcome(out: &Output) -> Result<MutationOutcome, String> {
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
    if err.contains("could not compile") && err.contains("error[") {
        return Ok(MutationOutcome::Uncompilable);
    }
    Err(crate::failure(out))
}
type SavedSources = Vec<(PathBuf, Option<Vec<u8>>)>;
fn restore_prior(dir: &Path, r: &Report) -> Result<SavedSources, io::Error> {
    let mut saved = Vec::new();
    for (name, prior) in &r.prior_sources {
        let path = dir.join(name);
        let current = match fs::read(&path) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if let Some(src) = prior {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, src)?;
        } else if current.is_some() {
            fs::remove_file(&path)?;
        }
        saved.push((path, current));
    }
    Ok(saved)
}
pub fn run(cli: &Config, root: &Path, cwd: &Path, r: &mut Report) -> Result<(), String> {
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
    if mutants.is_empty() && !r.regression_tests_changed && !cli.flags.contains(&crate::Flag::Mutate) {
        r.notices.push(Notice {
            file: "verify".into(),
            message: "0 mutation candidates".into(),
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
    if cli.scope == Scope::Staged {
        copy_index(root, temp)?;
    } else {
        copy_dir(root, temp).map_err(|e| format!("copy workspace: {e}"))?;
    }
    let dir = temp.join(cwd.strip_prefix(root).map_err(|e| e.to_string())?);
    r.verify_cargo = Some("failed".into());
    let baseline = test(&dir, temp, cli)?;
    if !baseline.status.success() {
        return Err(format!("baseline cargo test: {}", crate::failure(&baseline)));
    }
    if r.regression_tests_changed {
        counterfactual(&dir, temp, cli, r)?;
    }
    let mut results = Vec::new();
    for mutant in mutants {
        let path = dir.join(&mutant.file);
        let src = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let edited = mutant.apply(&src);
        if edited == src {
            return Err(format!("mutant source changed: {}", mutant.file));
        }
        fs::write(&path, edited).map_err(|e| e.to_string())?;
        let run = outcome(&test(&dir, temp, cli)?)?;
        fs::write(&path, src).map_err(|e| e.to_string())?;
        results.push((mutant, run));
    }
    let score = mutate::summarize_mutations(results);
    r.notices.push(Notice {
        file: "verify".into(),
        message: format!(
            "{} mutants: {} killed, {} survived, {} uncompilable, {} timed out",
            score.total, score.killed, score.survived, score.uncompilable, score.timed_out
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

fn counterfactual(dir: &Path, temp: &Path, cli: &Config, r: &mut Report) -> Result<(), String> {
    let saved = restore_prior(dir, r).map_err(|e| e.to_string())?;
    let prior = test(dir, temp, cli)?;
    let run = match outcome(&prior) {
        Ok(MutationOutcome::Killed) => TestRun::Failed,
        Ok(MutationOutcome::Survived) => TestRun::Passed,
        _ => TestRun::Inconclusive(crate::failure(&prior)),
    };
    let regression = mutate::counterfactual_result(run, TestRun::Passed);
    if let mutate::CounterfactualResult::Inconclusive(cause) = &regression {
        return Err(format!("counterfactual inconclusive: {cause}"));
    }
    r.notices.push(Notice {
        file: "counterfactual".into(),
        message: format!("{regression:?}"),
    });
    for (path, src) in saved {
        match src {
            Some(bytes) => fs::write(path, bytes),
            None => fs::remove_file(path),
        }
        .map_err(|e| e.to_string())?;
    }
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
