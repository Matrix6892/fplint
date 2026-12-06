//! Cargo orchestration and entry point for `fplint verify`.

pub(crate) use crate::verify_io::{clone_seed, install_prior, outcome};
pub(crate) use crate::verify_schema::TestBinaries;

use crate::{
    checked,
    domain::{json, mutate},
    report::{Finding, Notice, Principle},
    verify_io::{copy_dir, copy_index, run_with_timeout, Sandbox, TimedOutput, COMMAND_TIMEOUT},
    verify_runner::evaluate,
    verify_schema::direct_sources,
    Config, Path, PathBuf, Process, Report, Scope,
};
use std::{fs, time::Instant};

fn default_cargo_home(cwd: &Path) -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("CARGO_HOME") {
        return Some(cwd.join(home));
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".cargo"))
}

fn direct_args_ok(args: &[String]) -> bool {
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--workspace" | "--all" | "--locked" | "--offline" | "--all-features"
            | "--no-default-features" => {}
            "-p" | "--package" | "--features" | "-F" | "--exclude" => {
                if it.next().is_none() {
                    return false;
                }
            }
            s if s.starts_with("--package=")
                || s.starts_with("-p")
                || s.starts_with("--features=")
                || s.starts_with("-F")
                || s.starts_with("--exclude=") => {}
            _ => return false,
        }
    }
    true
}

fn metadata_args(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--all-features" | "--no-default-features" => out.push(arg.as_str()),
            "--features" | "-F" | "--manifest-path" => {
                if let Some(val) = it.next() {
                    out.push(arg.as_str());
                    out.push(val.as_str());
                }
            }
            s if s.starts_with("--features=")
                || s.starts_with("-F")
                || s.starts_with("--manifest-path=") =>
            {
                out.push(s);
            }
            _ => {}
        }
    }
    out
}

// The initial Cargo build already applied these selectors. Each libtest batch
// addresses exactly one of the artifacts it emitted, with the same build options.
fn batch_build_flags(args: &[String]) -> Vec<&str> {
    let mut retained = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = arg.split_once('=').map_or((arg.as_str(), false), |(f,_)| (f,true));
        match flag {
            "-p" | "--package" | "--exclude" | "--bin" | "--test" | "--example" | "--bench" => {
                if !inline { iter.next(); }
            }
            "--lib" | "--bins" | "--tests" | "--examples" | "--benches" | "--all-targets"
            | "--workspace" | "--all" => {}
            short if short.starts_with("-p") && !short.starts_with("--") => {}
            _ => retained.push(arg.as_str()),
        }
    }
    retained
}

pub(crate) struct Cargo {
    pub home: PathBuf,
    offline: bool,
    pub direct: bool,
}

impl Cargo {
    pub(crate) fn for_review_project(
        temp: &Path,
        cwd: &Path,
        project: &Path,
        cli: &Config,
    ) -> Result<(Self, Option<json::Json>), String> {
        let original = default_cargo_home(cwd);
        let isolated_home = temp.join("cargo-home");
        fs::create_dir(&isolated_home).map_err(|e| e.to_string())?;
        if let Some(orig) = &original {
            for config in ["config", "config.toml"] {
                let source = orig.join(config);
                if source.is_file() {
                    fs::copy(source, isolated_home.join(config)).map_err(|e| e.to_string())?;
                }
            }
        }
        let manifest = project.join("Cargo.toml");
        if cli.cargo_args.is_empty()
            && !project.ancestors().skip(1).any(|p| p.join("Cargo.toml").exists())
            && manifest.is_file()
        {
            if let Ok(src) = fs::read_to_string(&manifest) {
                if !src.contains("dev-dependencies")
                    && !src.contains("build-dependencies")
                    && crate::domain::metadata::single_package(
                        &manifest,
                        &src,
                        project.join("target"),
                    )
                    .is_some_and(|m| m.packages.iter().all(|p| p.dependencies.is_empty()))
                {
                    return Ok((
                        Self {
                            home: isolated_home,
                            offline: true,
                            direct: false,
                        },
                        None,
                    ));
                }
            }
        }
        Self::build_with_metadata(temp, cwd, project, cli, false, Some((original, isolated_home)))
    }

    fn new(temp: &Path, cwd: &Path, project: &Path, cli: &Config) -> Result<Self, String> {
        Self::build_with_metadata(temp, cwd, project, cli, true, None).map(|(c, _)| c)
    }

    fn build_with_metadata(
        temp: &Path,
        cwd: &Path,
        project: &Path,
        cli: &Config,
        enable_direct: bool,
        prepared_home: Option<(Option<PathBuf>, PathBuf)>,
    ) -> Result<(Self, Option<json::Json>), String> {
        let (original, isolated_home) = match prepared_home {
            Some(pair) => pair,
            None => {
                let original = default_cargo_home(cwd);
                let isolated_home = temp.join("cargo-home");
                fs::create_dir(&isolated_home).map_err(|e| e.to_string())?;
                if let Some(orig) = &original {
                    for config in ["config", "config.toml"] {
                        let source = orig.join(config);
                        if source.is_file() {
                            fs::copy(source, isolated_home.join(config))
                                .map_err(|e| e.to_string())?;
                        }
                    }
                }
                (original, isolated_home)
            }
        };
        let mut cargo = Self {
            home: isolated_home,
            offline: false,
            direct: false,
        };
        let meta_flags = metadata_args(&cli.cargo_args);
        let mut meta_cmd = cargo.command(project);
        meta_cmd
            .args(["metadata", "--offline", "--no-deps", "--format-version", "1"])
            .args(&meta_flags);
        let output = run_with_timeout(meta_cmd, COMMAND_TIMEOUT)?;
        let model = std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|s| json::parse(s).ok());
        let packages = model
            .as_ref()
            .and_then(|model| model.get("packages"))
            .map_or(&[][..], json::Json::items);
        let deps_empty = output.success()
            && !packages.is_empty()
            && packages.iter().all(|p| {
                p.get("dependencies")
                    .is_some_and(|deps| deps.items().is_empty())
            });
        if !deps_empty {
            if let Some(orig) = original {
                cargo.home = orig;
            }
            let mut offline_probe = cargo.command(project);
            offline_probe
                .args(["metadata", "--offline", "--format-version", "1"])
                .args(&meta_flags);
            cargo.offline = run_with_timeout(offline_probe, COMMAND_TIMEOUT)
                .is_ok_and(|out| out.success());
        } else {
            cargo.offline = true;
        }
        cargo.direct = enable_direct
            && direct_args_ok(&cli.cargo_args)
            && cargo.supports_direct(project, &temp.join("seed/project"), packages)?;
        Ok((cargo, model))
    }

    fn supports_direct(
        &self,
        project: &Path,
        workspace: &Path,
        packages: &[json::Json],
    ) -> Result<bool, String> {
        let configured = self.home.join("config").is_file()
            || self.home.join("config.toml").is_file()
            || project.ancestors().any(|dir| {
                dir.join(".cargo/config").is_file() || dir.join(".cargo/config.toml").is_file()
            });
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
        let bin = std::env::var_os("CARGO").unwrap_or_else(|| std::ffi::OsString::from("cargo"));
        let mut command = Process::new(bin);
        command
            .env("CARGO_HOME", &self.home)
            .env("CARGO_TERM_COLOR", "never")
            .current_dir(cwd);
        command
    }

    pub fn target_dir_for(&self, root: &Path) -> PathBuf {
        root.join("target")
    }

    fn build_command(&self, subcommand: &str, cwd: &Path, target: &Path) -> Process {
        let mut command = self.command(cwd);
        command
            .arg(subcommand)
            .args(self.offline.then_some("--offline"))
            .env("CARGO_TARGET_DIR", target)
            .env("CARGO_BUILD_BUILD_DIR", target);
        command
    }

    pub fn check_candidate(&self, cwd: &Path, root: &Path, cli: &Config) -> Result<(), String> {
        let target = self.target_dir_for(root);
        let mut cmd = self.build_command("check", cwd, &target);
        cmd.args(["--tests", "--quiet"]).args(&cli.cargo_args);
        let output = run_with_timeout(cmd, COMMAND_TIMEOUT)?;
        if !output.success() {
            return Err(format!("baseline cargo check: {}", output.failure_summary()));
        }
        Ok(())
    }

    pub fn test(
        &self,
        cwd: &Path,
        root: &Path,
        cli: &Config,
        args: &[&str],
    ) -> Result<TimedOutput, String> {
        let target = self.target_dir_for(root);
        let mut cmd = self.build_command("test", cwd, &target);
        cmd.arg("--quiet")
            .args(&cli.cargo_args)
            .args((!args.is_empty() && cli.cargo_args.is_empty()).then_some("--tests"))
            .args(args);
        run_with_timeout(cmd, COMMAND_TIMEOUT)
    }

    pub fn compile(
        &self,
        root: &Path,
        relative: &Path,
        cli: &Config,
    ) -> Result<Option<TestBinaries>, String> {
        let target = self.target_dir_for(root);
        let mut cmd = self.build_command("test", &root.join(relative), &target);
        cmd.args(["--no-run", "--message-format=json"])
            .args(&cli.cargo_args);
        let output = run_with_timeout(cmd, COMMAND_TIMEOUT)?;
        if !output.success() {
            return Ok(None);
        }
        TestBinaries::parse_and_stage(root, &target, &output.stdout)
    }

    pub(crate) fn metadata_no_deps(&self, cwd: &Path, cli: &Config) -> Result<TimedOutput, String> {
        let mut cmd = self.command(cwd);
        cmd.args(["metadata", "--no-deps", "--format-version", "1"])
            .args(self.offline.then_some("--offline"))
            .args(metadata_args(&cli.cargo_args));
        run_with_timeout(cmd, COMMAND_TIMEOUT)
    }

    pub(crate) fn compile_targets(
        &self,
        cwd: &Path,
        root: &Path,
        cli: &Config,
        target_args: &[String],
    ) -> Result<TimedOutput, String> {
        let target = self.target_dir_for(root);
        let mut cmd = self.build_command("test", cwd, &target);
        cmd.env("CARGO_INCREMENTAL", "0")
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
            .env("CARGO_PROFILE_TEST_DEBUG", "0")
            .args(["--no-run", "--message-format=json-render-diagnostics"])
            .args(&cli.cargo_args)
            .args(target_args);
        run_with_timeout(cmd, COMMAND_TIMEOUT)
    }

    pub(crate) fn run_cargo_test_batch(
        &self,
        cwd: &Path,
        root: &Path,
        cli: &Config,
        target_args: &[String],
        test_args: &[&str],
    ) -> Result<TimedOutput, String> {
        let target = self.target_dir_for(root);
        let mut cmd = self.build_command("test", cwd, &target);
        cmd.env("CARGO_INCREMENTAL", "0")
            .env("CARGO_PROFILE_DEV_DEBUG", "0")
            .env("CARGO_PROFILE_TEST_DEBUG", "0")
            .arg("--quiet")
            .args(batch_build_flags(&cli.cargo_args))
            .args(target_args)
            .arg("--")
            .args(test_args);
        run_with_timeout(cmd, COMMAND_TIMEOUT)
    }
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
            checked(
                Process::new("git")
                    .arg("show")
                    .arg(format!(":./{}", file.replace('\\', "/"))),
            )?
        } else {
            fs::read_to_string(&path).map_err(|e| format!("{file}: {e}"))?
        };
        mutants.extend(mutate::generate_mutants(file, &src, lines));
    }
    if mutants.is_empty() && r.regression_tests.is_empty() && !cli.flags.contains(&crate::Flag::Mutate)
    {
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
