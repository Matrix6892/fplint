//! Read sources relative to the project that owns their seal and effect settings.
use crate::{
    canonical, collect_files,
    domain::{
        context::{self, Outline},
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

fn command(cli: &Config) -> Result<String, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let target = if let Action::Context(loc) = &cli.action {
        let (file, line) = loc.rsplit_once(':').ok_or("expected FILE:LINE")?;
        Some((
            canonical(&cwd.join(file))?,
            line.parse::<usize>().map_err(|_| "invalid line")?,
        ))
    } else {
        None
    };
    let anchor = target
        .as_ref()
        .and_then(|(p, _)| p.parent())
        .unwrap_or(&cwd);
    let root = anchor
        .ancestors()
        .find(|p| {
            ["fplint.toml", ".fplint-seal.json"]
                .iter()
                .any(|name| p.join(name).is_file())
        })
        .or_else(|| anchor.ancestors().find(|p| p.join("Cargo.toml").is_file()))
        .unwrap_or(&cwd);
    let settings = settings(root, cli)?;
    let manifest = optional_text(&root.join(".fplint-seal.json"))?
        .map(|s| SealManifest::from_json(&s))
        .transpose()
        .map_err(|e| format!("invalid seal: {e:?}"))?
        .unwrap_or_default();
    let excluded: Vec<PathBuf> = settings.exclude.iter().map(|p| root.join(p)).collect();
    let mut files = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let paths = if target.is_some() {
        vec![root.to_owned()]
    } else {
        cli.paths
            .iter()
            .map(|p| canonical(&cwd.join(p)))
            .collect::<Result<_, _>>()?
    };
    for path in paths {
        collect_files(&path, &[], None, &excluded, &mut files, &mut visited, true)?;
    }
    let name = |p: &Path| {
        p.strip_prefix(root)
            .unwrap_or(p)
            .to_str()
            .map(str::to_owned)
            .ok_or("non-UTF8 source path")
    };
    let mut sources = Vec::new();
    for path in files {
        sources.push((
            name(&path)?,
            fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?,
        ));
    }
    if let Some((path, line)) = &target {
        let target_name = name(path)?;
        let (file, src) = sources
            .iter()
            .find(|(n, _)| *n == target_name)
            .ok_or("source outside selection")?;
        let outline = Outline::read(file, src, &settings.pure, &manifest);
        return context::packet(
            &outline,
            *line,
            &sources,
            &settings.pure,
            cli.budget.unwrap_or(200),
            &cli.format,
        )
        .map_err(|e| format!("{}:{line}: {e:?}", path.display()));
    }
    let outlines: Vec<_> = sources
        .iter()
        .map(|(n, s)| Outline::read(n, s, &settings.pure, &manifest))
        .collect();
    Ok(context::map(&outlines, &cli.format))
}
