use crate::verify_runner::evaluate;
use crate::{
    checked,
    domain::{
        json,
        mutate::{self, MutationOutcome},
    },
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
pub(super) struct Cargo {
    home: PathBuf,
    offline: bool,
    pub direct: bool,
}

impl Cargo {
    fn new(temp: &Path, cwd: &Path, project: &Path, cli: &Config) -> Result<Self, String> {
        let original = std::env::var_os("CARGO_HOME").map_or_else(
            || std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")),
            |home| Some(cwd.join(home)),
        );
        let home = temp.join("cargo-home");
        fs::create_dir(&home).map_err(|e| e.to_string())?;
        if let Some(original) = &original {
            for config in ["config", "config.toml"] {
                let source = original.join(config);
                if source.is_file() {
                    fs::copy(source, home.join(config)).map_err(|e| e.to_string())?;
                }
            }
        }
        let mut cargo = Self {
            home,
            offline: false,
            direct: false,
        };
        let output = cargo
            .command(project)
            .args(["metadata", "--offline", "--no-deps", "--format-version", "1"])
            .args(&cli.cargo_args)
            .output()
            .map_err(|e| format!("sandbox cargo metadata: {e}"))?;
        let model = std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|s| json::parse(s).ok());
        let packages = model
            .as_ref()
            .and_then(|model| model.get("packages"))
            .map_or(&[][..], json::Json::items);
        cargo.offline = output.status.success()
            && !packages.is_empty()
            && packages
                .iter()
                .all(|p| p.get("dependencies").is_some_and(|deps| deps.items().is_empty()));
        cargo.direct = cargo.offline
            && cli.cargo_args.is_empty()
            && cargo.supports_direct(project, &temp.join("seed/project"), packages)?;
        if !cargo.offline {
            if let Some(original) = original {
                cargo.copy_cache(&original)?;
            }
        }
        Ok(cargo)
    }

    fn copy_cache(&self, original: &Path) -> Result<(), String> {
        // Cargo owns extraction and lock files. Copy only the reusable downloads and indexes.
        for cache in ["registry/index", "registry/cache", "git/db"] {
            let source = original.join(cache);
            if source.is_dir() {
                let dest = self.home.join(cache);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                checked(
                    Process::new("cp")
                        .args(["-aL", "--reflink=auto", "--"])
                        .arg(source)
                        .arg(dest),
                )?;
            }
        }
        Ok(())
    }

    fn supports_direct(
        &self,
        project: &Path,
        workspace: &Path,
        packages: &[json::Json],
    ) -> Result<bool, String> {
        let configured = self.home.join("config").is_file()
            || self.home.join("config.toml").is_file()
            || project
                .ancestors()
                .any(|dir| dir.join(".cargo/config").is_file() || dir.join(".cargo/config.toml").is_file());
        let platform_override = std::env::vars_os().any(|(name, value)| {
            let name = name.to_string_lossy();
            matches!(name.as_ref(), "CARGO_BUILD_TARGET" | "CARGO_BUILD_RUSTFLAGS")
                || name.starts_with("CARGO_TARGET_")
                    && (name.ends_with("_RUNNER") || name.ends_with("_RUSTFLAGS"))
                || matches!(name.as_ref(), "RUSTFLAGS" | "CARGO_ENCODED_RUSTFLAGS")
                    && value.to_string_lossy().contains("prefer-dynamic")
        });
        let build_script = packages.iter().any(|p| {
            p.get("targets").is_some_and(|targets| {
                targets.items().iter().any(|target| {
                    target.get("kind").is_some_and(|kinds| {
                        kinds
                            .items()
                            .iter()
                            .any(|kind| kind.text() == Some("custom-build"))
                    })
                })
            })
        });
        if configured || platform_override || build_script {
            return Ok(false);
        }
        direct_sources(workspace)
    }

    fn command(&self, cwd: &Path) -> Process {
        let mut command = Process::new("timeout");
        command
            .args(["-k", "3s", "60s", "cargo"])
            .env("CARGO_HOME", &self.home)
            .env("CARGO_TERM_COLOR", "never")
            .current_dir(cwd);
        command
    }

    fn build_command(&self, subcommand: &str, cwd: &Path, root: &Path) -> Process {
        let target = root.join("target");
        let mut command = self.command(cwd);
        command
            .arg(subcommand)
            .args(self.offline.then_some("--offline"))
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_BUILD_BUILD_DIR", &target);
        command
    }

    pub fn check_candidate(&self, cwd: &Path, root: &Path) -> Result<(), String> {
        let output = self
            .build_command("check", cwd, root)
            .args(["--tests", "--quiet"])
            .output()
            .map_err(|e| format!("baseline cargo check: {e}"))?;
        if !output.status.success() {
            return Err(format!("baseline cargo check: {}", crate::failure(&output)));
        }
        Ok(())
    }

    pub fn test(&self, cwd: &Path, root: &Path, cli: &Config, args: &[&str]) -> Result<Output, String> {
        self.build_command("test", cwd, root)
            .arg("--quiet")
            .args(&cli.cargo_args)
            .args((!args.is_empty() && cli.cargo_args.is_empty()).then_some("--tests"))
            .args(args)
            .output()
            .map_err(|e| format!("cargo test: {e}"))
    }

    pub fn compile(&self, root: &Path, relative: &Path) -> Result<Option<TestBinaries>, String> {
        let output = self
            .build_command("test", &root.join(relative), root)
            .args(["--no-run", "--message-format=json"])
            .output()
            .map_err(|e| format!("compile mutation schema: {e}"))?;
        Ok(output
            .status
            .success()
            .then(|| TestBinaries::parse(root, &output.stdout))
            .flatten())
    }
}

/// Direct libtest execution needs neither rustdoc nor custom Cargo runners/harnesses.
fn direct_sources(dir: &Path) -> Result<bool, String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            if !direct_sources(&path)? {
                return Ok(false);
            }
            continue;
        }
        if path.file_name().is_some_and(|name| name == "Cargo.toml")
            && fs::read_to_string(&path)
                .map_err(|e| e.to_string())?
                .contains("harness")
        {
            return Ok(false);
        }
        if path.extension().is_some_and(|ext| ext == "rs") {
            let src = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let lexed = crate::domain::lexer::lex_full(&src);
            let source_macro = lexed.tokens.windows(2).any(|pair| {
                matches!(
                    pair[0].ident(),
                    Some("include" | "include_str" | "include_bytes" | "file" | "line" | "column")
                ) && pair[1].is_punct('!')
            });
            if source_macro
                || lexed.comments.iter().any(|comment| comment.is_doc)
                || lexed
                    .tokens
                    .iter()
                    .any(|token| matches!(token.ident(), Some("doc" | "path")))
                || src.contains("CARGO_MANIFEST_DIR")
                || src.contains("FPLINT_MUTANT")
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(super) struct TestBinaries(Vec<(PathBuf, PathBuf)>);

impl TestBinaries {
    fn parse(root: &Path, output: &[u8]) -> Option<Self> {
        let mut binaries = Vec::new();
        for line in std::str::from_utf8(output).ok()?.lines() {
            let record = json::parse(line).ok()?;
            if record.get("reason")?.text()? != "compiler-artifact"
                || !record.get("profile")?.get("test")?.is_true()
            {
                continue;
            }
            let binary = PathBuf::from(record.get("executable")?.text()?);
            binary.strip_prefix(root.join("target")).ok()?;
            let manifest = Path::new(record.get("manifest_path")?.text()?);
            binaries.push((manifest.parent()?.strip_prefix(root).ok()?.to_owned(), binary));
        }
        binaries.sort();
        binaries.dedup();
        (!binaries.is_empty()).then_some(Self(binaries))
    }

    pub fn run(&self, cargo: &Cargo, root: &Path, id: usize) -> Result<Option<MutationOutcome>, String> {
        let started = Instant::now();
        let target = root.join("target");
        for (relative, binary) in &self.0 {
            let remaining = std::time::Duration::from_secs(60).saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Ok(Some(MutationOutcome::TimedOut));
            }
            let out = Process::new("timeout")
                .args(["--verbose", "-k", "3s"])
                .arg(format!("{:.9}s", remaining.as_secs_f64()))
                .arg(binary)
                .arg("--quiet")
                .env("CARGO_HOME", &cargo.home)
                .env("CARGO_TARGET_DIR", &target)
                .env("CARGO_BUILD_BUILD_DIR", &target)
                .env("CARGO_TERM_COLOR", "never")
                .env("FPLINT_MUTANT", id.to_string())
                .current_dir(root.join(relative))
                .output()
                .map_err(|e| format!("run mutation schema test binary: {e}"))?;
            match out.status.code() {
                Some(0) => {}
                Some(124) => return Ok(Some(MutationOutcome::TimedOut)),
                Some(137) if String::from_utf8_lossy(&out.stderr).contains("sending signal KILL") => {
                    return Ok(Some(MutationOutcome::TimedOut));
                }
                Some(101) if String::from_utf8_lossy(&out.stdout).contains("test result: FAILED.") => {
                    return Ok(Some(MutationOutcome::Killed));
                }
                _ => return Ok(None),
            }
        }
        Ok(Some(MutationOutcome::Survived))
    }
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
    r.verify_cargo = Some("failed".into());
    let cargo = Cargo::new(temp, cwd, &seed.join(&relative), cli)?;
    let results = evaluate(&seed, &relative, &cargo, cli, mutants, r)?;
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
