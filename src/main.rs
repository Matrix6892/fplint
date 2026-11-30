//! Filesystem and subprocess boundary for the verification oracle.
mod domain;

use domain::{
    args::{self, Action, Command, Config, Flag, Format, Scope},
    config::{self, Settings},
    diff, lints,
    metadata::{self, Selection, WorkspaceMeta},
    report::{self, Report, Verdict},
    rules::{self, Options},
};
use std::{
    collections::BTreeSet,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Command as Process, ExitCode, Output},
};

fn main() -> ExitCode {
    match args::parse_os(std::env::args_os().skip(1)) {
        Ok(Command::Help) => {
            println!("{}", args::HELP);
            ExitCode::SUCCESS
        }
        Ok(Command::Run(cli)) => run(&cli),
        Err(e) => {
            eprintln!("fplint: {e}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Config) -> ExitCode {
    let mut r = Report::default();
    if let Err(problem) = execute(cli, &mut r) {
        r.tool_problems.push(problem);
    }
    report::deduplicate(&mut r);
    if let Some(path) = &cli.telemetry {
        let line = report::rendered(&mut r, &Format::Json, false);
        let appended = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| f.write_all(line.as_bytes()));
        if let Err(e) = appended {
            r.tool_problems.push(format!("{path}: {e}"));
        }
    }
    let output = report::rendered(&mut r, &cli.format, cli.flags.contains(&Flag::Full));
    if let Err(e) = std::io::stdout().lock().write_all(output.as_bytes()) {
        eprintln!("fplint: {e}");
        return ExitCode::from(2);
    }
    match report::verdict(&r) {
        Verdict::Clean => ExitCode::SUCCESS,
        Verdict::Violations => ExitCode::from(1),
        Verdict::ToolFailure => ExitCode::from(2),
    }
}

fn optional_text(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::read_to_string(path).map(Some).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn settings(root: &Path, cli: &Config) -> Result<Settings, String> {
    let path = root.join("fplint.toml");
    cli.settings(optional_text(&path)?.as_deref(), &path)
}

fn execute(cli: &Config, r: &mut Report) -> Result<(), String> {
    match &cli.action {
        Action::Stats(_) | Action::Verify => return Err(format!("{:?} is not implemented", cli.action)),
        Action::Check | Action::Init | Action::Doctor => {}
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let selection = Selection::from_args(&cli.cargo_args)?;
    let manifest = locate_manifest(&cwd, &selection)?;
    let meta = manifest.as_deref().map(workspace).transpose()?;
    r.coverage.metadata_ok = meta.is_some();
    let root = meta.as_ref().map(|m| m.workspace_root.as_path()).unwrap_or(&cwd);
    if cli.action == Action::Init {
        return init(root, cli.flags.contains(&Flag::Force));
    }
    let s = settings(root, cli)?;
    r.token_budget = Some(s.token_budget);
    if cli.flags.contains(&Flag::ExplainConfig) {
        r.notices.push(report::Notice { file: "fplint.toml".into(), message: s.explanation() });
    }
    let dirs = metadata::selected_roots(
        meta.as_ref(),
        manifest.as_deref(),
        &selection,
        &s.pure,
        cli.action == Action::Doctor,
        r,
    )?;
    if cli.action == Action::Doctor {
        doctor(root, r)?;
    } else {
        let boundary = if selection.explicit() || !cli.flags.contains(&Flag::ExplicitPaths) {
            meta.as_ref()
        } else {
            None
        };
        scan(cli, &cwd, &dirs, boundary, &s.options(), r)?;
        if cli.run_clippy {
            run_clippy(cli, r)?;
        }
    }
    s.apply_rules(&mut r.findings);
    Ok(())
}

fn locate_manifest(cwd: &Path, selection: &Selection) -> Result<Option<PathBuf>, String> {
    if let Some(path) = &selection.manifest {
        return canonical(path).map(Some);
    }
    for parent in cwd.ancestors() {
        let path = parent.join("Cargo.toml");
        if path.try_exists().map_err(|e| format!("{}: {e}", path.display()))? {
            return canonical(&path).map(Some);
        }
    }
    Ok(None)
}
fn canonical(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))
}

fn workspace(manifest: &Path) -> Result<WorkspaceMeta, String> {
    let mut cmd = Process::new("cargo");
    cmd.args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"]).arg(manifest);
    metadata::parse(&checked(&mut cmd)?)
}
fn checked(cmd: &mut Process) -> Result<String, String> {
    let output = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !output.status.success() {
        return Err(format!("{cmd:?}: {}", failure(&output)));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("{cmd:?}: {e}"))
}
fn failure(out: &Output) -> String {
    let err = String::from_utf8_lossy(&out.stderr);
    let tail = err.lines().rev().take(12).collect::<Vec<_>>();
    format!("{}: {}", out.status, tail.into_iter().rev().collect::<Vec<_>>().join(" | "))
}

fn init(root: &Path, force: bool) -> Result<(), String> {
    for (name, content) in
        [("fplint.toml", config::CONFIG_TEMPLATE), ("clippy.toml", config::CLIPPY_TOML_TEMPLATE)]
    {
        let path = root.join(name);
        if !force && path.is_file() {
            continue;
        }
        let temp = root.join(format!(".{name}.{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
        let install = file.write_all(content.as_bytes()).and_then(|()| {
            if force {
                return fs::rename(&temp, &path);
            }
            match fs::hard_link(&temp, &path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists && path.is_file() => Ok(()),
                result => result,
            }
        });
        if install.is_err() || !force {
            fs::remove_file(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
        }
        install.map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}
fn doctor(root: &Path, r: &mut Report) -> Result<(), String> {
    for (tool, args) in
        [("cargo", vec!["--version"]), ("rustc", vec!["--version"]), ("cargo", vec!["clippy", "--version"])]
    {
        if let Err(e) = checked(Process::new(tool).args(args)) {
            r.tool_problems.push(e);
        }
    }
    let clippy = optional_text(&root.join("clippy.toml"))?;
    r.tool_problems.extend(config::audit_clippy_toml(clippy.as_deref()).into_iter().map(|i| i.0));
    Ok(())
}

fn scan(
    cli: &Config,
    cwd: &Path,
    dirs: &[PathBuf],
    meta: Option<&WorkspaceMeta>,
    options: &Options,
    r: &mut Report,
) -> Result<(), String> {
    let roots = cli.scan_roots(cwd, dirs, r);
    let changed = git_changes(cli, r)?;
    let mut files = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for path in roots {
        if let Err(e) = collect_files(&path, dirs, meta, &mut files, &mut visited) {
            r.tool_problems.push(e);
        }
    }
    for path in files {
        if changed.as_ref().is_some_and(|paths| !paths.contains(&path)) {
            continue;
        }
        let name = path.strip_prefix(cwd).unwrap_or(&path).to_str().ok_or("non-UTF8 source path")?;
        let src = if cli.scope == Scope::Staged {
            checked(Process::new("git").arg("show").arg(format!(":./{name}")))
        } else {
            fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))
        };
        match src {
            Ok(src) => {
                r.findings.extend(rules::check(name, &src, options));
                r.obligations.extend(report::obligations(name, &src));
                r.coverage.files_scanned += 1;
            }
            Err(e) => r.tool_problems.push(e),
        }
    }
    Ok(())
}

fn collect_files(
    root: &Path,
    dirs: &[PathBuf],
    meta: Option<&WorkspaceMeta>,
    files: &mut BTreeSet<PathBuf>,
    visited: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let path = canonical(&path)?;
        if meta.is_some_and(|m| !m.in_scope(&path, dirs)) {
            continue;
        }
        let ty = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if ty.is_file() {
            if path.extension().is_some_and(|e| e == "rs") {
                files.insert(path);
            }
        } else if ty.is_dir() && visited.insert(path.clone()) {
            if meta.is_some()
                && !dirs.iter().any(|dir| dir.starts_with(&path))
                && path.join("Cargo.toml").try_exists().map_err(|e| format!("{}: {e}", path.display()))?
            {
                continue;
            }
            let entries = fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
                let name = entry.file_name();
                let s = name.to_str().ok_or("non-UTF8 directory entry")?;
                if !s.starts_with('.') && !matches!(s, "target" | "tests" | "benches" | "examples") {
                    pending.push(entry.path());
                }
            }
        } else if !ty.is_dir() {
            return Err(format!("unsupported file type: {}", path.display()));
        }
    }
    Ok(())
}

fn git_changes(cli: &Config, r: &mut Report) -> Result<Option<BTreeSet<PathBuf>>, String> {
    let probe = |args: &[&str]| {
        Process::new("git").args(args).env("LC_ALL", "C").output().map_err(|e| format!("git {args:?}: {e}"))
    };
    let in_repo = probe(&["rev-parse", "--is-inside-work-tree"])?;
    if !in_repo.status.success()
        && String::from_utf8_lossy(&in_repo.stderr).contains("not a git repository")
        && cli.scope == Scope::All
        && cli.base == "HEAD"
    {
        return Ok(None);
    }
    // All diff options must precede the revision.
    let base = if cli.base == "HEAD"
        && cli.scope != Scope::Staged
        && probe(&["rev-parse", "--verify", "--quiet", "HEAD"])?.status.code() == Some(1)
    {
        checked(Process::new("git").args(["hash-object", "-t", "tree", "--stdin"]))?.trim().to_owned()
    } else {
        cli.base.clone()
    };
    let git = |opts: &[&str]| checked(Process::new("git").args(cli.diff_args(opts, &base)));
    let patch = git(&["-U0"])?;
    r.notices.extend(diff::changed_checks(&patch));
    r.coverage.git_diff_ok = true;
    if cli.scope == Scope::All {
        return Ok(None);
    }
    let mut names = git(&["--relative", "--name-only", "--diff-filter=ACMRT", "-z"])?;
    if cli.scope == Scope::Changed {
        names.push_str(&checked(Process::new("git").args([
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ]))?);
    }
    let paths = names.split_terminator('\0').map(|s| canonical(Path::new(s))).collect::<Result<_, _>>()?;
    Ok(Some(paths))
}

fn run_clippy(cli: &Config, r: &mut Report) -> Result<(), String> {
    if cli.scope == Scope::Staged {
        checked(Process::new("git").args(["diff-files", "--quiet", "--"]))
            .map_err(|e| format!("Clippy requires the working tree to match the index for --staged: {e}"))?;
    }
    let output = Process::new("cargo")
        .args(["clippy", "--message-format=json"])
        .args(&cli.cargo_args)
        .arg("--")
        .args(lints::clippy_flags())
        .output()
        .map_err(|e| format!("cargo clippy: {e}"))?;
    lints::record_build(&output.stdout, output.stderr.len(), output.status.success(), &failure(&output), r)
}
