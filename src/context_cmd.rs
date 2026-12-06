//! Read sources relative to the project that owns their seal and effect settings.
use crate::{
    canonical, collect_files,
    domain::{
        args::Flag,
        context::{self, Outline},
        graph::{self, ProjectGraph},
        seal::SealManifest,
    },
    fs, optional_text, settings, Action, BTreeSet, Config, ExitCode, Path, PathBuf, Write,
};

pub fn run(cli: &Config) -> ExitCode {
    match command(cli).and_then(|s| {
        std::io::stdout()
            .lock()
            .write_all(s.as_bytes())
            .map_err(|e| e.to_string())
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fplint: {e}");
            ExitCode::from(2)
        }
    }
}

fn locate_root<'a>(anchor: &'a Path, cwd: &'a Path) -> &'a Path {
    anchor
        .ancestors()
        .find(|p| {
            ["fplint.toml", ".fplint-seal.json"]
                .iter()
                .any(|name| p.join(name).is_file())
        })
        .or_else(|| anchor.ancestors().find(|p| p.join("Cargo.toml").is_file()))
        .unwrap_or(cwd)
}

pub(super) fn load_sources(
    root: &Path,
    paths: Vec<PathBuf>,
    excluded: &[PathBuf],
) -> Result<Vec<(String, String)>, String> {
    let mut files = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for path in paths {
        collect_files(&path, &[], None, excluded, &mut files, &mut visited, true)?;
    }
    let name = |p: &Path| crate::rel_slash(p.strip_prefix(root).unwrap_or(p));
    let mut sources = Vec::with_capacity(files.len());
    for path in files {
        sources.push((
            name(&path)?,
            fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?,
        ));
    }
    Ok(sources)
}

pub(super) fn graph_with_metadata(
    root: &Path,
    sources: &[(String, String)],
    settings: &crate::Settings,
    manifest: &SealManifest,
    meta: Option<&crate::WorkspaceMeta>,
) -> ProjectGraph {
    let mut imports = graph::CrateImports::new();
    if let Some(meta) = meta {
        for (file, _) in sources {
            let path = root.join(file);
            let Some(owner) = meta
                .packages
                .iter()
                .filter(|p| path.starts_with(&p.root_dir))
                .max_by_key(|p| p.root_dir.components().count())
            else {
                continue;
            };
            for target in &meta.packages {
                let Some(lib) = &target.lib_name else {
                    continue;
                };
                let Ok(prefix) = target.root_dir.strip_prefix(root) else {
                    continue;
                };
                let alias = if owner.id == target.id {
                    lib
                } else if let Some((_, alias)) = owner
                    .path_dependencies
                    .iter()
                    .find(|(dir, _)| dir == &target.root_dir)
                {
                    alias.as_ref().unwrap_or(lib)
                } else {
                    continue;
                };
                if let Some(prefix) = prefix.to_str() {
                    imports.insert(
                        (file.clone(), alias.replace('-', "_")),
                        prefix.replace('\\', "/"),
                    );
                }
            }
        }
    }
    ProjectGraph::with_imports(sources, &settings.pure, manifest, &imports)
}

fn build_graph(
    root: &Path,
    sources: &[(String, String)],
    settings: &crate::Settings,
    manifest: &SealManifest,
) -> ProjectGraph {
    if sources.iter().all(|(file, _)| file.starts_with("src/")) {
        return ProjectGraph::build(sources, &settings.pure, manifest);
    }
    let cargo = root.join("Cargo.toml");
    let meta = cargo
        .is_file()
        .then(|| crate::workspace(&cargo).ok())
        .flatten();
    graph_with_metadata(root, sources, settings, manifest, meta.as_ref())
}

fn command(cli: &Config) -> Result<String, String> {
    let cwd = canonical(&std::env::current_dir().map_err(|e| e.to_string())?)?;
    match &cli.action {
        Action::Context(loc) => run_context(cli, &cwd, loc),
        Action::Graph(target) => run_graph(cli, &cwd, target.as_deref()),
        Action::Map => run_map(cli, &cwd),
        Action::Check
        | Action::Doctor
        | Action::Init
        | Action::Verify
        | Action::Review(_)
        | Action::Stats(_)
        | Action::Seal(_)
        | Action::Obligations => Err("unsupported context command".into()),
    }
}

fn load_project_state(
    root: &Path,
    cli: &Config,
) -> Result<(crate::Settings, SealManifest, Vec<PathBuf>), String> {
    let settings = settings(root, cli)?;
    let manifest = optional_text(&root.join(".fplint-seal.json"))?
        .map(|s| SealManifest::from_json(&s))
        .transpose()
        .map_err(|e| format!("invalid seal: {e:?}"))?
        .unwrap_or_default();
    let excluded: Vec<PathBuf> = settings.exclude.iter().map(|p| root.join(p)).collect();
    Ok((settings, manifest, excluded))
}

fn run_map(cli: &Config, cwd: &Path) -> Result<String, String> {
    let root = locate_root(cwd, cwd);
    let (settings, manifest, excluded) = load_project_state(root, cli)?;
    let paths: Vec<PathBuf> = cli
        .paths
        .iter()
        .map(|p| canonical(&cwd.join(p)))
        .collect::<Result<_, _>>()?;
    let sources = load_sources(root, paths, &excluded)?;
    let outlines = crate::parallel_files(&sources, |(n, s)| {
        Outline::read(n, s, &settings.pure, &manifest)
    })?;
    Ok(context::map(&outlines, &cli.format))
}

fn run_context(cli: &Config, cwd: &Path, loc: &str) -> Result<String, String> {
    let (file, line) = loc.rsplit_once(':').ok_or("expected FILE:LINE")?;
    let path = canonical(&cwd.join(file))?;
    let line = line.parse::<usize>().map_err(|_| "invalid line")?;
    let anchor = path.parent().unwrap_or(cwd);
    let root = locate_root(anchor, cwd);
    let (settings, manifest, excluded) = load_project_state(root, cli)?;
    let sources = load_sources(root, vec![root.to_owned()], &excluded)?;
    let target_name = crate::rel_slash(path.strip_prefix(root).unwrap_or(&path))?;
    let (file_name, src) = sources
        .iter()
        .find(|(n, _)| *n == target_name)
        .ok_or("source outside selection")?;
    let outline = Outline::read(file_name, src, &settings.pure, &manifest);
    let graph = build_graph(root, &sources, &settings, &manifest);
    let graph_info = graph::render::context_info(&graph, file_name, line);
    context::packet_with_graph(
        &outline,
        line,
        &sources,
        &settings.pure,
        cli.budget.unwrap_or(200),
        &cli.format,
        graph_info.as_ref(),
    )
    .map_err(|e| format!("{}:{line}: {e:?}", path.display()))
}

fn run_graph(cli: &Config, cwd: &Path, target: Option<&str>) -> Result<String, String> {
    let full = cli.flags.contains(&Flag::Full);
    let budget = cli.budget.unwrap_or(200);
    if let Some(raw) = target {
        if let Some((file, line)) = raw.rsplit_once(':') {
            if line.parse::<usize>().is_ok() {
                let path = canonical(&cwd.join(file))?;
                let anchor = path.parent().unwrap_or(cwd);
                let root = locate_root(anchor, cwd);
                let (settings, manifest, excluded) = load_project_state(root, cli)?;
                let sources = load_sources(root, vec![root.to_owned()], &excluded)?;
                let graph = build_graph(root, &sources, &settings, &manifest);
                let rel = crate::rel_slash(path.strip_prefix(root).unwrap_or(&path))?;
                return graph::render::render_target(
                    &graph,
                    &format!("{rel}:{line}"),
                    &cli.format,
                    budget,
                    full,
                );
            }
        }
        let candidate = cwd.join(raw);
        if candidate.exists() {
            let scan_path = canonical(&candidate)?;
            let anchor = if scan_path.is_dir() {
                scan_path.as_path()
            } else {
                scan_path.parent().unwrap_or(cwd)
            };
            let root = locate_root(anchor, cwd).to_owned();
            let (settings, manifest, excluded) = load_project_state(&root, cli)?;
            let sources = load_sources(&root, vec![scan_path], &excluded)?;
            let graph = build_graph(&root, &sources, &settings, &manifest);
            return Ok(graph::render::render_overview(
                &graph,
                &cli.format,
                budget,
                full,
            ));
        }
        let root = locate_root(cwd, cwd);
        let (settings, manifest, excluded) = load_project_state(root, cli)?;
        let sources = load_sources(root, vec![root.to_owned()], &excluded)?;
        let graph = build_graph(root, &sources, &settings, &manifest);
        return graph::render::render_target(&graph, raw, &cli.format, budget, full);
    }
    let root = locate_root(cwd, cwd);
    let (settings, manifest, excluded) = load_project_state(root, cli)?;
    let paths: Vec<PathBuf> = if cli.flags.contains(&Flag::ExplicitPaths) {
        cli.paths
            .iter()
            .map(|p| canonical(&cwd.join(p)))
            .collect::<Result<_, _>>()?
    } else {
        vec![root.to_owned()]
    };
    let sources = load_sources(root, paths, &excluded)?;
    let graph = build_graph(root, &sources, &settings, &manifest);
    Ok(graph::render::render_overview(
        &graph,
        &cli.format,
        budget,
        full,
    ))
}
