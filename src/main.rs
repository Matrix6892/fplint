//! Filesystem and subprocess boundary for the verification oracle.
mod contracts;
mod context_cmd;
pub mod domain;
mod events;
mod git;
mod review_cmd;
mod review_runner;
use git::git_changes;
mod verification;
mod verify_io;
mod verify_runner;
mod verify_schema;

use domain::{
    args::{self, Action, Command, Config, Flag, Scope},
    config::{self, Settings},
    diff, lints,
    metadata::{self, Selection, WorkspaceMeta},
    repair,
    report::{self, Report, Verdict},
    rules,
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
    if matches!(cli.action, Action::Review(_)) {
        return review_cmd::run(cli);
    }
    if matches!(cli.action, Action::Map | Action::Context(_) | Action::Graph(_)) {
        return context_cmd::run(cli);
    }
    if let Action::Stats(path) = &cli.action {
        return match events::stats(path) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("fplint: {error}");
                ExitCode::from(2)
            }
        };
    }
    if matches!(cli.action, Action::Seal(_) | Action::Obligations) {
        return match contracts::command(cli) {
            Ok((message, code)) => {
                println!("{message}");
                ExitCode::from(code)
            }
            Err(e) => {
                eprintln!("fplint: {e}");
                ExitCode::from(2)
            }
        };
    }
    let start = std::time::Instant::now();
    let mut r = Report::default();
    let mut snapshots = Vec::new();
    if let Err(problem) = execute(cli, &mut r, &mut snapshots) {
        r.tool_problems.push(problem);
    }
    report::deduplicate(&mut r);
    let full = cli.flags.contains(&Flag::Full);
    let mut output = report::rendered(&mut r, &cli.format, full);
    if let Some(path) = &cli.telemetry {
        if let Err(error) = events::append(path, cli, &r, start.elapsed(), &snapshots) {
            r.tool_problems.push(error);
            output = report::rendered(&mut r, &cli.format, full);
        }
    }
    if let Err(e) = std::io::stdout().lock().write_all(output.as_bytes()) {
        eprintln!("fplint: {e}");
        return ExitCode::from(2);
    }
    match report::verdict(&r) {
        Verdict::Clean | Verdict::Partial => ExitCode::SUCCESS,
        Verdict::Violations => ExitCode::from(1),
        Verdict::ToolFailure => ExitCode::from(2),
    }
}

fn optional_text(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => fs::read_to_string(path)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn settings(root: &Path, cli: &Config) -> Result<Settings, String> {
    let path = root.join("fplint.toml");
    cli.settings(optional_text(&path)?.as_deref(), &path)
}

fn execute(
    cli: &Config,
    r: &mut Report,
    snapshots: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let cwd = canonical(&std::env::current_dir().map_err(|e| e.to_string())?)?;
    let selection = Selection::from_args(&cli.cargo_args)?;
    let local_file_check = cli.action == Action::Check
        && !cli.run_clippy
        && !selection.explicit()
        && cli.flags.contains(&Flag::ExplicitPaths)
        && cli.paths.iter().all(|p| Path::new(p).is_file());
    let manifest = if local_file_check {
        None
    } else {
        locate_manifest(&cwd, &selection)?
    };
    let load = if cli.action == Action::Check && !cli.run_clippy {
        workspace
    } else {
        cargo_workspace
    };
    let meta = manifest.as_deref().map(load).transpose()?;
    r.coverage.metadata_ok = meta.is_some();
    let root = meta
        .as_ref()
        .map(|m| m.workspace_root.as_path())
        .or_else(|| {
            cwd.ancestors().find(|p| (local_file_check && p.join("fplint.toml").is_file())
                || (cli.action == Action::Check && p.join(".fplint-seal.json").is_file()))
        })
        .unwrap_or(&cwd);
    if cli.action == Action::Init {
        return init(root, cli, meta.as_ref(), r);
    }
    let s = settings(root, cli)?;
    r.token_budget = Some(s.token_budget);
    if cli.flags.contains(&Flag::ExplainConfig) {
        r.notices.push(report::Notice {
            file: "fplint.toml".into(),
            message: s.explanation(),
        });
    }
    let dirs = metadata::selected_roots(
        meta.as_ref(),
        manifest.as_deref(),
        &selection,
        &s.pure,
        cli.action == Action::Doctor,
        r,
    )?;
    let resolved = resolve_pure_boundary_graph(cli, manifest.as_deref(), meta.as_ref(), &dirs, &s, r)?;
    if cli.action == Action::Doctor {
        doctor(root, &dirs, &s, resolved.as_ref(), r)?;
    } else {
        let boundary = if selection.explicit() || !cli.flags.contains(&Flag::ExplicitPaths) {
            meta.as_ref()
        } else {
            None
        };
        scan(cli, &cwd, &dirs, boundary, &s, r, snapshots)?;
        if cli.action == Action::Check {
            contracts::automatic(root, &s, r, cli)?;
        }
        if cli.action == Action::Verify {
            verification::run(cli, root, &cwd, r)?;
        } else if cli.run_clippy {
            run_clippy(cli, &s, manifest.as_deref(), r)?;
        } else if cli.action == Action::Check {
            r.coverage.skipped.push("clippy".into());
            r.coverage.skipped.push("typecheck".into());
        }
    }
    r.suppressed_rules = s
        .rules
        .iter()
        .filter(|(_, level)| level.is_none())
        .map(|(name, _)| name.clone())
        .collect();
    s.apply_rules(&mut r.findings);
    Ok(())
}

fn locate_manifest(cwd: &Path, selection: &Selection) -> Result<Option<PathBuf>, String> {
    if let Some(path) = &selection.manifest {
        return canonical(path).map(Some);
    }
    for parent in cwd.ancestors() {
        let path = parent.join("Cargo.toml");
        if path
            .try_exists()
            .map_err(|e| format!("{}: {e}", path.display()))?
        {
            return canonical(&path).map(Some);
        }
    }
    Ok(None)
}
fn canonical(path: &Path) -> Result<PathBuf, String> {
    let resolved = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(strip_verbatim(resolved))
}

#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

fn rel_slash(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| "non-UTF8 source path".into())
}

fn workspace(manifest: &Path) -> Result<WorkspaceMeta, String> {
    let root = manifest.parent().ok_or("manifest has no parent")?;
    let src = fs::read_to_string(manifest).map_err(|e| e.to_string())?;
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    if root.ancestors().skip(1).any(|p| p.join("Cargo.toml").exists()) {
        return cargo_workspace(manifest);
    }
    if let Some(meta) = metadata::single_package(manifest, &src, target.clone()) {
        return Ok(meta);
    }
    // Workspace membership can change through globs without any manifest edit.
    if src.contains("workspace") {
        return cargo_workspace(manifest);
    }
    let cache_dir = target.join(".fplint-cache");
    if fs::create_dir_all(&cache_dir).is_err() {
        return cargo_workspace(manifest);
    }
    let cache = cache_dir.join(report::stable_id(
        "metadata-v2",
        &manifest.to_string_lossy(),
        "",
    ));
    let stamp = || -> Option<String> {
        let mut stamp = String::new();
        for path in [manifest.to_owned(), root.join("Cargo.lock")] {
            if !path.try_exists().ok()? {
                stamp.push_str("missing ");
                continue;
            }
            let info = fs::metadata(&path).ok()?;
            stamp.push_str(&format!(
                "{:?} {} {} ",
                info.modified().ok()?,
                info.len(),
                metadata::sha256(&fs::read(path).ok()?)?
            ));
        }
        for dir in ["", "src", "src/bin", "examples", "tests", "benches"] {
            let base = root.join(dir);
            stamp.push_str(&format!(
                "{:?} ",
                fs::metadata(&base).and_then(|m| m.modified()).ok()
            ));
            if matches!(dir, "src/bin" | "examples" | "tests" | "benches") {
                if let Ok(entries) = fs::read_dir(&base) {
                    let mut subdirs: Vec<_> = entries
                        .flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|e| e.path())
                        .collect();
                    subdirs.sort();
                    for sub in subdirs {
                        stamp.push_str(&format!(
                            "{}:{:?} ",
                            sub.file_name().unwrap_or_default().to_string_lossy(),
                            fs::metadata(&sub).and_then(|m| m.modified()).ok()
                        ));
                    }
                }
            }
        }
        Some(stamp)
    };
    let initial = stamp();
    if let Some(key) = &initial {
        if let Ok(saved) = fs::read_to_string(&cache) {
            if let Some((saved_key, raw)) = saved.split_once('\n') {
                if key == saved_key {
                    if let Ok(meta) = metadata::parse(raw) {
                        return Ok(meta);
                    }
                }
            }
        }
    }
    let raw = cargo_metadata(manifest)?;
    let meta = metadata::parse(&raw)?;
    if let Some(key) = initial.filter(|before| stamp().as_ref() == Some(before)) {
        // Cache publication is best effort. Cargo already provided a valid result.
        let _publication = atomic_write(&cache, &format!("{key}\n{raw}"));
    }
    Ok(meta)
}

fn cargo_workspace(manifest: &Path) -> Result<WorkspaceMeta, String> {
    metadata::parse(&cargo_metadata(manifest)?)
}

fn cargo_metadata(manifest: &Path) -> Result<String, String> {
    let mut cmd = Process::new("cargo");
    cmd.args([
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
    ])
    .arg(manifest);
    checked(&mut cmd)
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
    format!(
        "{}: {}",
        out.status,
        tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
    )
}

fn install_file(dir: &Path, name: &str, content: &str, force: bool) -> Result<bool, String> {
    let path = dir.join(name);
    if !force && path.is_file() {
        return Ok(false);
    }
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let write_result = {
        let mut file =
            fs::File::create_new(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
        file.write_all(content.as_bytes())
    };
    let install = write_result.and_then(|()| {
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
    Ok(true)
}

fn init(
    root: &Path,
    cli: &Config,
    meta: Option<&WorkspaceMeta>,
    r: &mut Report,
) -> Result<(), String> {
    let force = cli.flags.contains(&Flag::Force);
    let boundaries = cli.flags.contains(&Flag::Boundaries);
    install_file(root, "fplint.toml", config::CONFIG_TEMPLATE, force)?;
    if !boundaries {
        install_file(root, "clippy.toml", config::CLIPPY_TOML_TEMPLATE, force)?;
        return Ok(());
    }
    let s = settings(root, cli)?;
    let pure_pkgs: Vec<_> = meta
        .map(|m| {
            m.packages
                .iter()
                .filter(|p| s.pure.pure_crates.contains(&p.name))
                .collect()
        })
        .unwrap_or_default();
    let root_is_pure = pure_pkgs.iter().any(|p| p.root_dir == root);
    let root_clippy = if root_is_pure {
        domain::boundaries::BOUNDARIES_CLIPPY_TOML_TEMPLATE
    } else {
        config::CLIPPY_TOML_TEMPLATE
    };
    install_file(root, "clippy.toml", root_clippy, force)?;
    if pure_pkgs.is_empty() {
        r.notices.push(report::Notice {
            file: "fplint.toml".into(),
            message: format!(
                "boundaries: no workspace crate matched pure_crates {:?}; set pure_crates = [\"<crate>\"] in fplint.toml and re-run `fplint init --boundaries`",
                s.pure.pure_crates
            ),
        });
        return Ok(());
    }
    for pkg in pure_pkgs {
        if pkg.root_dir != root {
            install_file(
                &pkg.root_dir,
                "clippy.toml",
                domain::boundaries::BOUNDARIES_CLIPPY_TOML_TEMPLATE,
                force,
            )?;
        }
        let clippy_rel = rel_slash(
            pkg.root_dir
                .join("clippy.toml")
                .strip_prefix(root)
                .unwrap_or(Path::new("clippy.toml")),
        )?;
        let entry_path = if pkg.root_dir.join("src/lib.rs").is_file() {
            pkg.root_dir.join("src/lib.rs")
        } else {
            pkg.root_dir.join("src/main.rs")
        };
        let entry_rel = rel_slash(
            entry_path
                .strip_prefix(root)
                .unwrap_or(Path::new("src/lib.rs")),
        )?;
        r.notices.push(report::Notice {
            file: clippy_rel,
            message: format!(
                "boundaries ready for `{}`; add to top of {entry_rel}: {}",
                pkg.name,
                domain::boundaries::BOUNDARY_ATTRIBUTES_SNIPPET.replace('\n', " ")
            ),
        });
    }
    Ok(())
}

fn resolve_pure_boundary_graph(
    cli: &Config,
    manifest: Option<&Path>,
    meta: Option<&WorkspaceMeta>,
    dirs: &[PathBuf],
    s: &Settings,
    r: &mut Report,
) -> Result<Option<domain::boundaries::ResolvedGraph>, String> {
    let (Some(manifest), Some(meta)) = (manifest, meta) else {
        return Ok(None);
    };
    let has_pure_in_scope = meta
        .packages
        .iter()
        .any(|p| s.pure.pure_crates.contains(&p.name) && dirs.contains(&p.root_dir));
    if !has_pure_in_scope {
        return Ok(None);
    }
    let allow_network = cli.action == Action::Doctor || cli.run_clippy;
    let Some(graph) = resolved_cargo_metadata(manifest, &cli.cargo_args, allow_network)? else {
        return Ok(None);
    };
    r.findings.retain(|f| f.rule != "pure-crate-dependency");
    r.findings.extend(
        graph
            .transitive_violations(&s.pure, dirs)
            .into_iter()
            .map(|v| v.to_finding()),
    );
    Ok(Some(graph))
}

fn resolved_cargo_metadata(
    manifest: &Path,
    cargo_args: &[String],
    allow_network: bool,
) -> Result<Option<domain::boundaries::ResolvedGraph>, String> {
    let forwarded = forward_metadata_flags(cargo_args);
    let run_meta = |offline: bool| -> Result<String, String> {
        let mut cmd = Process::new("cargo");
        cmd.args(["metadata", "--format-version", "1", "--manifest-path"])
            .arg(manifest)
            .args(offline.then_some("--offline"))
            .args(&forwarded);
        checked(&mut cmd)
    };
    let raw = match run_meta(true) {
        Ok(raw) => raw,
        Err(_) if allow_network => run_meta(false)?,
        Err(_) => return Ok(None),
    };
    domain::boundaries::ResolvedGraph::parse(&raw).map(Some)
}

fn forward_metadata_flags(cargo_args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = cargo_args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--all-features" | "--no-default-features" => out.push(arg.clone()),
            "--features" | "-F" | "--filter-platform" => {
                if let Some(val) = it.next() {
                    out.push(arg.clone());
                    out.push(val.clone());
                }
            }
            "--target" => {
                if let Some(val) = it.next() {
                    out.push("--filter-platform".into());
                    out.push(val.clone());
                }
            }
            s if s.starts_with("--features=")
                || s.starts_with("-F")
                || s.starts_with("--filter-platform=") =>
            {
                out.push(s.to_owned());
            }
            s if s.starts_with("--target=") => {
                out.push(format!("--filter-platform={}", &s["--target=".len()..]));
            }
            _ => {}
        }
    }
    out
}

fn atomic_write(path: &Path, text: &str) -> Result<(), String> {
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let write_result = {
        let mut file =
            fs::File::create_new(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
        file.write_all(text.as_bytes())
    };
    let result = write_result.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        if let Err(cleanup_err) = fs::remove_file(&temp) {
            eprintln!("{}: {cleanup_err}", temp.display());
        }
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}
fn doctor(
    root: &Path,
    dirs: &[PathBuf],
    s: &Settings,
    resolved: Option<&domain::boundaries::ResolvedGraph>,
    r: &mut Report,
) -> Result<(), String> {
    for (tool, args) in [
        ("cargo", vec!["--version"]),
        ("rustc", vec!["--version"]),
        ("cargo", vec!["clippy", "--version"]),
    ] {
        if let Err(e) = checked(Process::new(tool).args(args)) {
            r.tool_problems.push(e);
        }
    }
    let clippy = optional_text(&root.join("clippy.toml"))?;
    r.tool_problems.extend(
        config::audit_clippy_toml(clippy.as_deref())
            .into_iter()
            .map(|i| i.0),
    );
    if let Some(graph) = resolved {
        let ws_manifest = optional_text(&graph.workspace_root().join("Cargo.toml"))?;
        for pkg in graph.workspace_pure_packages(&s.pure, dirs) {
            let local_clippy = optional_text(&pkg.root_dir.join("clippy.toml"))?;
            let effective_clippy = local_clippy.as_deref().or(clippy.as_deref());
            let entry_src = pkg
                .primary_entry()
                .map(optional_text)
                .transpose()?
                .flatten();
            let pkg_manifest = optional_text(&pkg.manifest_path)?;
            let violations = graph.violations_for_package(pkg, &s.pure);
            let audit = domain::boundaries::audit_pure_crate_boundary(
                pkg,
                graph.workspace_root(),
                effective_clippy,
                entry_src.as_deref(),
                pkg_manifest.as_deref(),
                ws_manifest.as_deref(),
                violations,
            );
            r.notices.push(audit.notice());
        }
    }
    Ok(())
}

fn audit_head_file(path: &Path, cwd: &Path, report: &mut Report) -> Result<(), String> {
    let path = canonical(path)?;
    let Some(repo) = path.ancestors().find(|p| p.join(".git").exists()) else {
        return Ok(());
    };
    let relative = path.strip_prefix(repo).map_err(|e| e.to_string())?;
    let rel_git = rel_slash(relative)?;
    let old = Process::new("git")
        .current_dir(repo)
        .arg("show")
        .arg(format!("HEAD:{rel_git}"))
        .output()
        .map_err(|e| e.to_string())?;
    if old.status.success() {
        let before = String::from_utf8(old.stdout).map_err(|e| e.to_string())?;
        let after = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let name = rel_slash(path.strip_prefix(cwd).unwrap_or(relative))?;
        for n in diff::audit_test_integrity(&name, Some(&before), Some(&after)) {
            report.notices.push(report::Notice {
                file: format!("{}:{}", n.file, n.line),
                message: format!("test {}: {:?}", n.test, n.kind),
            });
        }
        report.coverage.git_diff_ok = true;
    }
    Ok(())
}

fn scope_name<'a>(path: &'a Path, cwd: &Path) -> &'a str {
    let relative = path.strip_prefix(cwd).unwrap_or(path);
    if relative.as_os_str().is_empty() {
        "."
    } else if relative.is_absolute() {
        relative.file_name().and_then(|s| s.to_str()).unwrap_or(".")
    } else {
        relative.to_str().unwrap_or(".")
    }
}

fn scan(
    cli: &Config,
    cwd: &Path,
    dirs: &[PathBuf],
    meta: Option<&WorkspaceMeta>,
    settings: &Settings,
    r: &mut Report,
    snapshots: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let roots = cli.scan_roots(cwd, dirs, r);
    if cli.flags.contains(&Flag::ExplicitPaths) {
        r.coverage.scope_desc = cli
            .paths
            .iter()
            .map(|name| scope_name(Path::new(name), cwd))
            .collect::<Vec<_>>()
            .join(", ");
    }
    let config_root = meta.map(|m| m.workspace_root.as_path()).unwrap_or(cwd);
    let excluded: Vec<_> = settings.exclude.iter().map(|p| config_root.join(p))
        .filter(|p| !cli.flags.contains(&Flag::ExplicitPaths) || !roots.iter().any(|root| root.starts_with(p)))
        .collect();
    let changed = if cli.action == Action::Check
        && !cli.run_clippy
        && cli.flags.contains(&Flag::ExplicitPaths)
        && cli.telemetry.is_none()
        && cli.scope == Scope::All
        && cli.base == "HEAD"
    {
        for path in roots.iter().filter(|path| path.is_file()) {
            audit_head_file(path, cwd, r)?;
        }
        None
    } else {
        git_changes(cli, &roots, dirs, meta, &excluded, r)?
    };
    let mut files = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let scan_roots = match meta {
        Some(m) if !cli.flags.contains(&Flag::ExplicitPaths) && cli.action == Action::Check => m
            .packages
            .iter()
            .filter(|p| dirs.contains(&p.root_dir))
            .flat_map(|p| p.source_roots.iter().cloned())
            .collect(),
        _ => roots,
    };
    for path in scan_roots {
        if let Err(e) = collect_files(
            &path,
            dirs,
            meta,
            if cli.flags.contains(&Flag::ExplicitPaths) && path.is_file() {
                &[]
            } else {
                &excluded
            },
            &mut files,
            &mut visited,
            false,
        ) {
            r.tool_problems.push(e);
        }
    }
    let mut sources = Vec::new();
    let mut source_paths = Vec::new();
    for path in files {
        if changed.as_ref().is_some_and(|paths| !paths.contains(&path)) {
            continue;
        }
        let name = rel_slash(
            path.strip_prefix(cwd)
                .or_else(|_| path.strip_prefix(config_root))
                .unwrap_or_else(|_| Path::new(path.file_name().unwrap_or_default())),
        )?;
        let src = if cli.scope == Scope::Staged {
            let rel_staged = rel_slash(path.strip_prefix(cwd).map_err(|e| e.to_string())?)?;
            checked(
                Process::new("git")
                    .arg("show")
                    .arg(format!(":./{rel_staged}")),
            )
        } else {
            fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))
        };
        match src {
            Ok(src) => {
                source_paths.push(path);
                sources.push((name, src));
            }
            Err(e) => r.tool_problems.push(e),
        }
    }
    let context_sources = load_cross_file_context(
        cli,
        &sources,
        &source_paths,
        cwd,
        config_root,
        dirs,
        meta,
        &excluded,
        settings,
    )?;
    check_sources(sources, &context_sources, (cwd, meta), cli, settings, r, snapshots)
}

#[expect(
    clippy::too_many_arguments,
    reason = "sibling graph context needs CLI scope, roots, metadata, exclusions, and purity settings"
)]
fn load_cross_file_context(
    cli: &Config,
    sources: &[(String, String)],
    source_paths: &[PathBuf],
    cwd: &Path,
    config_root: &Path,
    dirs: &[PathBuf],
    meta: Option<&WorkspaceMeta>,
    excluded: &[PathBuf],
    settings: &Settings,
) -> Result<Vec<(String, String)>, String> {
    let is_subset = cli.flags.contains(&Flag::ExplicitPaths) || cli.scope != Scope::All;
    if !is_subset {
        return Ok(Vec::new());
    }
    let mut roots = BTreeSet::new();
    for ((name, _), path) in sources.iter().zip(source_paths) {
        if rules::is_pure_path(name, &settings.pure.pure_dirs) {
            let root = path.ancestors().skip(1)
                .find(|p| p.join("Cargo.toml").is_file() || p.join("fplint.toml").is_file())
                .unwrap_or(config_root);
            if !settings.exclude.iter().any(|ex| path.starts_with(root.join(ex))) {
                roots.insert(root);
            }
        }
    }
    let known: BTreeSet<&str> = sources.iter().map(|(n, _)| n.as_str()).collect();
    let mut sibling_files = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let mut extra = std::collections::BTreeMap::new();
    for root in roots {
        let mut all_excluded = excluded.to_vec();
        all_excluded.extend(settings.exclude.iter().map(|ex| root.join(ex)));
        if cli.scope == Scope::Staged {
            extra.extend(load_staged_siblings(root, cwd, config_root, dirs, meta, &all_excluded, &known)?);
        } else {
            collect_files(root, dirs, meta, &all_excluded, &mut sibling_files, &mut visited, false)?;
        }
    }
    for path in sibling_files {
        let name = rel_slash(
            path.strip_prefix(cwd)
                .or_else(|_| path.strip_prefix(config_root))
                .unwrap_or(&path),
        )?;
        if known.contains(name.as_str()) {
            continue;
        }
        let src = fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?;
        extra.insert(name, src);
    }
    Ok(extra.into_iter().collect())
}

fn load_staged_siblings(
    project_root: &Path,
    cwd: &Path,
    config_root: &Path,
    dirs: &[PathBuf],
    meta: Option<&WorkspaceMeta>,
    excluded: &[PathBuf],
    known: &BTreeSet<&str>,
) -> Result<Vec<(String, String)>, String> {
    let Some(repo_root) = project_root.ancestors().find(|p| p.join(".git").exists()) else {
        return Ok(Vec::new());
    };
    let rel_root = project_root.strip_prefix(repo_root).unwrap_or(Path::new(""));
    let mut cmd = Process::new("git");
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(repo_root)
        .args(["ls-files", "--cached", "-z", "--"]);
    if rel_root.as_os_str().is_empty() {
        cmd.arg(".");
    } else {
        cmd.arg(rel_root);
    }
    let listed = checked(&mut cmd)?;
    let mut extra = Vec::new();
    for rel_repo in listed.split_terminator('\0') {
        if !rel_repo.ends_with(".rs") {
            continue;
        }
        let abs_path = repo_root.join(rel_repo);
        let rel_to_project = abs_path.strip_prefix(project_root).unwrap_or(&abs_path);
        if is_skipped_graph_path(rel_to_project)
            || excluded.iter().any(|p| abs_path.starts_with(p))
            || meta.is_some_and(|m| !m.in_scope(&abs_path, dirs))
        {
            continue;
        }
        let name = rel_slash(
            abs_path
                .strip_prefix(cwd)
                .or_else(|_| abs_path.strip_prefix(project_root))
                .or_else(|_| abs_path.strip_prefix(config_root))
                .unwrap_or_else(|_| Path::new(abs_path.file_name().unwrap_or_default())),
        )?;
        if known.contains(name.as_str()) {
            continue;
        }
        let src = checked(
            Process::new("git")
                .env("GIT_OPTIONAL_LOCKS", "0")
                .current_dir(repo_root)
                .args(["show", &format!(":{rel_repo}")]),
        )?;
        extra.push((name, src));
    }
    Ok(extra)
}

fn is_skipped_graph_path(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str().to_str().is_some_and(|s| {
            s.starts_with('.')
                || s == "target"
                || matches!(s, "tests" | "tests.rs" | "benches" | "examples")
        })
    })
}

fn check_sources(
    mut sources: Vec<(String, String)>,
    context_sources: &[(String, String)],
    workspace: (&Path, Option<&WorkspaceMeta>),
    cli: &Config,
    settings: &Settings,
    r: &mut Report,
    snapshots: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let mut all_sources = sources.clone();
    all_sources.extend(context_sources.iter().cloned());
    let test_children = rules::cfg_test_child_files(&all_sources);
    if !test_children.is_empty() {
        sources.retain(|(name, _)| !test_children.contains(name));
        all_sources.retain(|(name, _)| !test_children.contains(name));
    }
    let options = settings.options();
    let cross_try_from: Vec<String> = if all_sources.len() > 1 {
        let mut all = BTreeSet::new();
        for (_, src) in &all_sources {
            let (tokens, _) =
                rules::production_code(domain::lexer::lex_full(src).tokens, Vec::new());
            all.extend(rules::validation::validated_targets(&tokens));
        }
        all.into_iter().collect()
    } else {
        Vec::new()
    };
    let has_pure = all_sources
        .iter()
        .any(|(name, _)| rules::is_pure_path(name, &settings.pure.pure_dirs));
    let has_shell = all_sources
        .iter()
        .any(|(name, _)| !rules::is_pure_path(name, &settings.pure.pure_dirs));
    let leak_hits = if has_pure && has_shell {
        let graph = context_cmd::graph_with_metadata(workspace.0, &all_sources, settings,
            &domain::seal::SealManifest::default(), workspace.1);
        graph.leak_hits_by_file()
    } else {
        std::collections::BTreeMap::new()
    };
    let outputs = parallel_files(&sources, |(name, src)| {
        let extra = leak_hits.get(name).map_or(&[][..], Vec::as_slice);
        rules::check_detailed_with_context(name, src, &options, &cross_try_from, extra)
    })?;
    for ((name, src), out) in sources.into_iter().zip(outputs) {
        r.findings.extend(out.findings);
        r.obligations
            .extend(out.obligations.into_iter().map(|o| report::Obligation {
                file: o.file,
                line: o.line,
                fn_name: o.enclosing_fn_name.unwrap_or_default(),
                kind: o.kind,
            }));
        if cli.action == Action::Verify {
            r.changed_lines
                .entry(name.clone())
                .or_insert_with(|| (1..=src.lines().count()).collect());
        }
        r.coverage.files_scanned += 1;
        if cli.telemetry.is_some() {
            snapshots.push((name, src));
        }
    }
    Ok(())
}

fn parallel_files<T: Send>(
    files: &[(String, String)],
    run: impl Fn(&(String, String)) -> T + Sync,
) -> Result<Vec<T>, String> {
    if files.len() < 8 {
        return Ok(files.iter().map(run).collect());
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(8);
    std::thread::scope(|scope| {
        let handles: Vec<_> = files
            .chunks(files.len().div_ceil(workers))
            .map(|chunk| scope.spawn(|| chunk.iter().map(&run).collect::<Vec<_>>()))
            .collect();
        let mut out = Vec::with_capacity(files.len());
        for handle in handles {
            out.extend(handle.join().map_err(|_| "source worker failed")?);
        }
        Ok(out)
    })
}

fn collect_files(
    root: &Path,
    dirs: &[PathBuf],
    meta: Option<&WorkspaceMeta>,
    excluded: &[PathBuf],
    files: &mut BTreeSet<PathBuf>,
    visited: &mut BTreeSet<PathBuf>,
    with_tests: bool,
) -> Result<(), String> {
    let mut pending = vec![canonical(root)?];
    while let Some(path) = pending.pop() {
        if with_tests && !path.starts_with(root) {
            continue;
        }
        if excluded.iter().any(|p| path.starts_with(p))
            || meta.is_some_and(|m| !m.in_scope(&path, dirs))
        {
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
                && path
                    .join("Cargo.toml")
                    .try_exists()
                    .map_err(|e| format!("{}: {e}", path.display()))?
            {
                continue;
            }
            let entries = fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("{}: {e}", path.display()))?;
                let name = entry.file_name();
                let s = name.to_str().ok_or("non-UTF8 directory entry")?;
                if !s.starts_with('.')
                    && s != "target"
                    && (with_tests || !matches!(s, "tests" | "tests.rs" | "benches" | "examples"))
                {
                    let child = entry.path();
                    pending.push(
                        if entry.file_type().map_err(|e| e.to_string())?.is_symlink() {
                            canonical(&child)?
                        } else {
                            child
                        },
                    );
                }
            }
        } else if !ty.is_dir() {
            return Err(format!("unsupported file type: {}", path.display()));
        }
    }
    Ok(())
}

fn run_clippy(
    cli: &Config,
    settings: &Settings,
    manifest: Option<&Path>,
    r: &mut Report,
) -> Result<(), String> {
    if cli.scope == Scope::Staged {
        checked(Process::new("git").args(["diff-files", "--quiet", "--"]))
            .map_err(|e| format!("Clippy requires the working tree to match the index for --staged: {e}"))?;
    }
    let output = Process::new("cargo")
        .args(["clippy", "--message-format=json"])
        .args(&cli.cargo_args)
        .arg("--")
        .args(lints::clippy_flags_for(settings))
        .output()
        .map_err(|e| format!("cargo clippy: {e}"))?;
    lints::record_build_for(
        &output.stdout,
        output.status.success(),
        &failure(&output),
        settings.profile,
        r,
    )?;
    if !cli.flags.contains(&Flag::Full) && !r.errors.is_empty() {
        let stdout = std::str::from_utf8(&output.stdout).map_err(|e| e.to_string())?;
        let messages: Vec<_> = stdout
            .lines()
            .filter_map(repair::RustcMessage::parse)
            .filter(|d| {
                d.level == lints::Level::Error && d.code.as_deref().is_none_or(|c| c.starts_with('E'))
            })
            .collect();
        if !messages.is_empty() {
            let index = resolved_symbols(&messages, manifest, &cli.cargo_args);
            let (packet, _) = repair::compress_with_signatures(&messages, r.token_budget, |m| {
                let (Some((query, receiver)), Some(symbols)) = (
                    repair::signature_query(m),
                    m.package_id.as_ref().and_then(|id| index.get(id)),
                ) else {
                    return Vec::new();
                };
                domain::sigindex::find_closest_signatures(&query, receiver.as_deref(), symbols, 2)
                    .into_iter()
                    .map(|s| s.render(cli.format == args::Format::Json))
                    .collect()
            });
            r.repair_packet = Some(packet);
        }
    }
    Ok(())
}

/// Metadata failures only remove optional evidence from an existing compiler error.
fn resolved_symbols(
    messages: &[repair::RustcMessage],
    manifest: Option<&Path>,
    args: &[String],
) -> std::collections::BTreeMap<String, Vec<domain::sigindex::SymbolSig>> {
    let mut indices = std::collections::BTreeMap::new();
    let consumers: BTreeSet<_> = messages
        .iter()
        .filter(|m| repair::signature_query(m).is_some())
        .filter_map(|m| m.package_id.as_ref())
        .collect();
    let Some(manifest) = manifest.filter(|_| !consumers.is_empty()) else {
        return indices;
    };
    let mut cmd = Process::new("cargo");
    cmd.args([
        "metadata",
        "--offline",
        "--format-version",
        "1",
        "--manifest-path",
    ])
    .arg(manifest);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--features" | "-F" => {
                if let Some(val) = it.next() {
                    cmd.arg(arg).arg(val);
                }
            }
            "--no-default-features" | "--all-features" => {
                cmd.arg(arg);
            }
            _ if arg.starts_with("--features=") || arg.starts_with("-F") => {
                cmd.arg(arg);
            }
            _ => {}
        }
    }
    let Ok(raw) = checked(&mut cmd) else {
        return indices;
    };
    let Ok(graph) = metadata::signature_graph(&raw) else {
        return indices;
    };
    for id in consumers {
        let mut index = Vec::new();
        let deps = graph.edges.get(id);
        for pkg in &graph.crates {
            let names = deps
                .into_iter()
                .flatten()
                .filter(|(_, target)| target == &pkg.id)
                .map(|(name, _)| name);
            for name in names.chain((&pkg.id == id).then_some(&pkg.name)) {
                index.extend(source_index(name, &pkg.entry));
                let doc = graph.target.join("doc").join(format!("{}.json", pkg.name));
                if graph.crates.iter().filter(|p| p.name == pkg.name).count() == 1 {
                    if let Ok(raw) = fs::read_to_string(doc) {
                        index.extend(domain::sigindex::versioned_rustdoc(
                            name,
                            &pkg.version,
                            &raw,
                        ));
                    }
                }
            }
        }
        indices.insert(id.clone(), index);
    }
    indices
}
fn source_index(name: &str, entry: &Path) -> Vec<domain::sigindex::SymbolSig> {
    let mut index = Vec::new();
    let Some(root) = entry.parent() else {
        return index;
    };
    let mut pending = vec![(String::new(), entry.to_owned())];
    let mut seen = BTreeSet::new();
    while let Some((module, path)) = pending.pop() {
        let Ok(file) = path.canonicalize() else {
            continue;
        };
        if !seen.insert(file) {
            continue;
        }

        let Ok(src) = fs::read_to_string(path) else {
            continue;
        };
        let (items, children) = domain::sigindex::index_module(name, &module, &src);
        index.extend(items);
        for child in children {
            let stem = root.join(&child);
            let flat = stem.with_extension("rs");
            let nested = stem.join("mod.rs");
            if flat.is_file() {
                pending.push((child, flat));
            } else if nested.is_file() {
                pending.push((child, nested));
            }
        }
    }
    index
}
