//! Source collection and atomic publication for the seal command.
use crate::{
    args::SealAction,
    canonical, collect_files,
    domain::seal::{self, Drift, ReopenRecord, SealManifest},
    fs,
    metadata::Selection,
    optional_text,
    report::{Finding, Notice, Principle},
    Action, BTreeSet, Config, Flag, Path, PathBuf, Report, Settings,
};
const MANIFEST: &str = ".fplint-seal.json";
const LOCK_FILE: &str = ".fplint-seal.lock";
type Sources = Vec<(String, String)>;

fn sources(root: &Path, settings: &Settings, cli: &Config) -> Result<Sources, String> {
    let excluded: Vec<_> = settings.exclude.iter().map(|p| root.join(p)).collect();
    if cli.scope == crate::Scope::Staged {
        let list = crate::checked(
            crate::Process::new("git")
                .current_dir(root)
                .args(["ls-files", "-z", "--", "*.rs"]),
        )?;
        let mut result = Vec::new();
        for name in list.split_terminator('\0') {
            if excluded.iter().any(|p| root.join(name).starts_with(p)) {
                continue;
            }
            let src = crate::checked(
                crate::Process::new("git")
                    .current_dir(root)
                    .args(["show", &format!(":./{name}")]),
            )?;
            result.push((name.into(), src));
        }
        return Ok(result);
    }
    let mut paths = BTreeSet::new();
    collect_files(
        root,
        &[],
        None,
        &excluded,
        &mut paths,
        &mut BTreeSet::new(),
        true,
    )?;
    paths
        .into_iter()
        .map(|p| {
            let name = p
                .strip_prefix(root)
                .map_err(|_| format!("outside project: {}", p.display()))?;
            let src = fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            Ok((crate::rel_slash(name)?, src))
        })
        .collect()
}
fn load(root: &Path) -> Result<Option<SealManifest>, String> {
    optional_text(&root.join(MANIFEST))?
        .map(|s| SealManifest::from_json(&s).map_err(|e| format!("{MANIFEST}: {e:?}")))
        .transpose()
}
pub fn automatic(
    root: &Path,
    settings: &Settings,
    report: &mut Report,
    cli: &Config,
) -> Result<(), String> {
    let Some(manifest) = load(root)? else {
        return Ok(());
    };
    for d in seal::check_seal_drift(&manifest, &sources(root, settings, cli)?) {
        let message = d.describe();
        if d.change == Drift::Added {
            report.notices.push(Notice {
                file: d.item.file,
                message,
            });
        } else {
            report.findings.push(Finding::source(
                &d.item.file,
                d.item.line,
                Principle::P1,
                "reopen",
                message,
                &[],
            ));
        }
    }
    Ok(())
}
fn drift_output(drift: &[seal::SealDrift]) -> (String, u8) {
    if drift.is_empty() {
        return ("seal: clean".into(), 0);
    }
    let lines: Vec<_> = drift
        .iter()
        .map(|d| format!("{}:{} {}", d.item.file, d.item.line, d.describe()))
        .collect();
    (
        lines.join("\n"),
        u8::from(drift.iter().any(|d| d.change != Drift::Added)),
    )
}
pub fn command(cli: &Config) -> Result<(String, u8), String> {
    let cwd = canonical(&std::env::current_dir().map_err(|e| e.to_string())?)?;
    let cargo = crate::locate_manifest(&cwd, &Selection::from_args(&cli.cargo_args)?)?;
    let root = match cargo {
        Some(manifest) => crate::workspace(&manifest)?.workspace_root,
        None => cwd
            .ancestors()
            .find(|p| p.join(MANIFEST).is_file() || p.join("fplint.toml").is_file())
            .unwrap_or(&cwd)
            .to_owned(),
    };
    let settings = crate::settings(&root, cli)?;
    let paths: Vec<PathBuf> = if cli.flags.contains(&Flag::ExplicitPaths) {
        cli.paths
            .iter()
            .map(|p| canonical(&cwd.join(p)))
            .collect::<Result<_, _>>()?
    } else {
        vec![root.clone()]
    };
    let selected = |file: &str| paths.iter().any(|p| root.join(file).starts_with(p));
    let write = matches!(
        cli.action,
        Action::Seal(SealAction::Update | SealAction::Reopen(_))
    );
    // Lock a dedicated regular file (opening a directory handle fails with ACCESS_DENIED on Windows).
    let _lock = if write {
        let lock_file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(root.join(LOCK_FILE))
            .map_err(|e| e.to_string())?;
        lock_file.lock().map_err(|e| e.to_string())?;
        Some(lock_file)
    } else {
        None
    };
    let files = sources(&root, &settings, cli)?;
    let manifest = load(&root)?;
    if cli.action == Action::Obligations {
        let candidate = files.iter().any(|(file, src)| {
            selected(file)
                && !file.split('/').any(|part| part == "tests")
                && (src.contains("todo") || src.contains("unimplemented"))
                && !crate::domain::rules::extract_obligations(file, src).is_empty()
        });
        let mut open = if candidate {
            seal::analyze_obligations(&files, manifest.as_ref())
        } else {
            Vec::new()
        };
        open.retain(|o| selected(&o.file));
        return Ok((
            seal::checklist(&open, &cli.format),
            u8::from(!open.is_empty()),
        ));
    }
    if manifest.is_none() && cli.action != Action::Seal(SealAction::Update) {
        return Err(format!("missing {MANIFEST}; run fplint seal"));
    }
    let mut manifest = manifest.unwrap_or_default();
    let drift = seal::check_seal_drift(&manifest, &files);
    match &cli.action {
        Action::Seal(SealAction::Check) => return Ok(drift_output(&drift)),
        Action::Seal(SealAction::Update) => {
            let scoped: Vec<_> = drift
                .into_iter()
                .filter(|d| selected(&d.item.file))
                .collect();
            if scoped.iter().any(|d| d.change != Drift::Added) {
                return Ok(drift_output(&scoped));
            }
            manifest.items.retain(|i| !selected(&i.file));
            manifest.items.extend(
                seal::contracts(&files)
                    .into_iter()
                    .filter(|i| selected(&i.file)),
            );
        }
        Action::Seal(SealAction::Reopen(request)) => {
            reopen(&mut manifest, &drift, request)?;
        }
        Action::Check
        | Action::Doctor
        | Action::Init
        | Action::Verify
        | Action::Review(_)
        | Action::Stats(_)
        | Action::Map
        | Action::Context(_)
        | Action::Graph(_)
        | Action::Obligations => return Err("expected seal action".into()),
    }
    manifest.items.sort_by(|a, b| a.key().cmp(&b.key()));
    crate::atomic_write(&root.join(MANIFEST), &manifest.to_json())?;
    Ok((format!("seal: {} contracts", manifest.items.len()), 0))
}

fn reopen(
    manifest: &mut SealManifest,
    drift: &[seal::SealDrift],
    request: &crate::args::ReopenRequest,
) -> Result<(), String> {
    let name = &request.name;
    let matches: Vec<_> = drift
        .iter()
        .filter(|d| {
            (d.item.name == *name
                || format!("{}:{}:{}", d.item.file, d.item.scope, d.item.name) == *name)
                && d.change != Drift::Added
        })
        .collect();
    let [change] = matches.as_slice() else {
        return Err(format!(
            "expected one changed contract named {name}, found {}",
            matches.len()
        ));
    };
    let old_sig = match &change.change {
        Drift::Modified { old_sig, .. } | Drift::Removed { old_sig } => old_sig,
        Drift::Added => return Err("added contract cannot reopen".into()),
    };
    let pos = manifest
        .items
        .iter()
        .position(|i| i.key() == change.item.key() && i.signature == *old_sig)
        .ok_or("missing sealed item")?;
    let old = manifest.items.remove(pos);
    let new_sig = if matches!(change.change, Drift::Modified { .. }) {
        manifest.items.push(change.item.clone());
        Some(change.item.signature.clone())
    } else {
        None
    };
    manifest.reopened.push(ReopenRecord {
        item: old,
        applied: true,
        new_sig,
        reason: request.reason.clone(),
    });
    Ok(())
}
