//! Cargo package selection and the P6 manifest boundary.
use super::{
    config::PureConfig,
    json::{self, Json},
    report::{stable_id, Finding, Principle, Severity},
};
use std::path::{Path, PathBuf};

pub struct Package {
    pub id: String,
    pub name: String,
    pub manifest_path: PathBuf,
    pub root_dir: PathBuf,
    pub dependencies: Vec<String>,
    pub source_roots: Vec<PathBuf>,
}
pub struct WorkspaceMeta {
    pub workspace_root: PathBuf,
    pub packages: Vec<Package>,
    pub default_members: Vec<String>,
    pub target_directory: PathBuf,
}

fn text<'a>(node: &'a Json, key: &str) -> Result<&'a str, String> {
    node.get(key)
        .and_then(Json::text)
        .ok_or_else(|| format!("metadata: invalid {key}"))
}
fn items<'a>(node: &'a Json, key: &str) -> Result<&'a [Json], String> {
    match node.get(key) {
        Some(Json::Arr(items)) => Ok(items),
        _ => Err(format!("metadata: invalid {key}")),
    }
}
fn ids(node: &Json, key: &str) -> Result<Vec<String>, String> {
    items(node, key)?
        .iter()
        .map(|id| {
            id.text()
                .map(str::to_owned)
                .ok_or_else(|| format!("metadata: invalid {key} id"))
        })
        .collect()
}
pub fn parse(src: &str) -> Result<WorkspaceMeta, String> {
    let node = json::parse(src).map_err(|e| format!("invalid metadata JSON at {}", e.at))?;
    let workspace_root = PathBuf::from(text(&node, "workspace_root")?);
    let target_directory = PathBuf::from(text(&node, "target_directory")?);
    let members = ids(&node, "workspace_members")?;
    let default_members = ids(&node, "workspace_default_members")?;
    let mut packages = Vec::new();
    for pkg in items(&node, "packages")? {
        let id = text(pkg, "id")?.to_owned();
        if !members.contains(&id) {
            continue;
        }
        let name = text(pkg, "name")?.to_owned();
        let manifest_path = PathBuf::from(text(pkg, "manifest_path")?);
        let root_dir = manifest_path.parent().ok_or("manifest has no parent")?.to_owned();
        let mut dependencies = Vec::new();
        for dep in items(pkg, "dependencies")? {
            match dep.get("kind") {
                Some(Json::Null) => dependencies.push(text(dep, "name")?.into()),
                Some(Json::Str(kind)) if kind == "dev" || kind == "build" => {}
                _ => return Err("metadata: invalid dependency kind".into()),
            }
        }
        let mut source_roots = Vec::new();
        for target in items(pkg, "targets")? {
            let kinds = items(target, "kind")?;
            if kinds
                .iter()
                .any(|k| matches!(k.text(), Some("test" | "example" | "bench")))
            {
                continue;
            }
            let src = PathBuf::from(text(target, "src_path")?);
            let root = if kinds.iter().any(|k| k.text() == Some("custom-build")) {
                src
            } else {
                src.parent().ok_or("target has no parent")?.to_owned()
            };
            source_roots.push(root);
        }
        packages.push(Package {
            id,
            name,
            manifest_path,
            root_dir,
            dependencies,
            source_roots,
        });
    }
    if packages.len() != members.len() {
        return Err("metadata: missing workspace member".into());
    }
    Ok(WorkspaceMeta {
        workspace_root,
        packages,
        default_members,
        target_directory,
    })
}

pub fn check_pure_crate_deps(meta: &WorkspaceMeta, pure: &PureConfig) -> Vec<Finding> {
    let mut findings = Vec::new();
    for pkg in &meta.packages {
        if !pure.pure_crates.contains(&pkg.name) {
            continue;
        }
        let file = pkg
            .manifest_path
            .strip_prefix(&meta.workspace_root)
            .unwrap_or(&pkg.manifest_path)
            .display()
            .to_string();
        for dep in &pkg.dependencies {
            if pure.forbidden_io_crates.contains(dep) {
                let rule = "pure-crate-dependency";
                findings.push(Finding {
                    file: file.clone(),
                    line: 1,
                    col: 1,
                    severity: Severity::Error,
                    principle: Principle::P6,
                    stable_id: stable_id(rule, &file, dep),
                    rule: rule.into(),
                    hint: format!("pure crate {} depends on {dep}", pkg.name),
                });
            }
        }
    }
    findings
}

#[derive(Default)]
pub struct Selection {
    pub manifest: Option<PathBuf>,
    packages: Vec<String>,
    excluded: Vec<String>,
    workspace: bool,
}
impl Selection {
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        let mut s = Self::default();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            let (flag, inline) = arg
                .split_once('=')
                .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
            let mut value = || {
                inline
                    .or_else(|| it.next().map(String::as_str))
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| format!("{flag} requires a value"))
            };
            match flag {
                "--manifest-path" => {
                    if s.manifest.is_some() {
                        return Err("duplicate --manifest-path".into());
                    }
                    s.manifest = Some(value()?.into());
                }
                "--package" | "-p" => s.packages.push(value()?.into()),
                "--exclude" => s.excluded.push(value()?.into()),
                "--workspace" | "--all" => s.workspace = true,
                other if other.starts_with("-p") && !other.starts_with("--") => {
                    s.packages.push(other[2..].to_string())
                }
                _ => {}
            }
        }
        Ok(s)
    }
    pub fn explicit(&self) -> bool {
        self.workspace || self.manifest.is_some() || !self.packages.is_empty() || !self.excluded.is_empty()
    }
    pub fn resolve<'a>(&self, meta: &'a WorkspaceMeta, manifest: &Path) -> Result<Vec<&'a Package>, String> {
        for name in self.packages.iter().chain(&self.excluded) {
            if !meta.packages.iter().any(|p| p.name == *name) {
                return Err(format!("unknown package {name}"));
            }
        }
        if !self.excluded.is_empty() && !self.workspace {
            return Err("--exclude requires --workspace".into());
        }
        let member = meta.packages.iter().find(|p| p.manifest_path == manifest);
        let mut selected = Vec::new();
        for p in &meta.packages {
            let include = if self.workspace {
                true
            } else if !self.packages.is_empty() {
                self.packages.contains(&p.name)
            } else if let Some(current) = member {
                p.id == current.id
            } else {
                meta.default_members.contains(&p.id)
            };
            if include && !self.excluded.contains(&p.name) {
                selected.push(p);
            }
        }
        if selected.is_empty() {
            return Err("empty Cargo package selection".into());
        }
        Ok(selected)
    }
}

impl WorkspaceMeta {
    pub fn in_scope(&self, path: &Path, dirs: &[PathBuf]) -> bool {
        if path.starts_with(&self.target_directory) {
            return false;
        }
        if dirs.iter().any(|dir| dir.starts_with(path)) {
            return true;
        }
        let owner = self
            .packages
            .iter()
            .filter(|p| path.starts_with(&p.root_dir))
            .max_by_key(|p| p.root_dir.components().count());
        owner.is_some_and(|p| dirs.contains(&p.root_dir))
    }
}

pub fn scope(
    meta: &WorkspaceMeta,
    manifest: &Path,
    selection: &Selection,
    pure: &PureConfig,
    doctor: bool,
) -> Result<(Vec<PathBuf>, Vec<Finding>), String> {
    let packages = if doctor && !selection.explicit() {
        meta.packages.iter().collect()
    } else {
        selection.resolve(meta, manifest)?
    };
    let dirs: Vec<_> = packages.iter().map(|p| p.root_dir.clone()).collect();
    let findings = check_pure_crate_deps(meta, pure)
        .into_iter()
        .filter(|f| {
            meta.workspace_root
                .join(&f.file)
                .parent()
                .is_some_and(|p| dirs.iter().any(|d| d == p))
        })
        .collect();
    Ok((dirs, findings))
}

pub fn selected_roots(
    meta: Option<&WorkspaceMeta>,
    manifest: Option<&Path>,
    selection: &Selection,
    pure: &PureConfig,
    doctor: bool,
    r: &mut super::report::Report,
) -> Result<Vec<PathBuf>, String> {
    let mut dirs = Vec::new();
    if let (Some(m), Some(path)) = (meta, manifest) {
        let (roots, findings) = scope(m, path, selection, pure, doctor)?;
        dirs = roots;
        r.findings.extend(findings);
    } else if selection.explicit() || doctor {
        return Err("no Cargo workspace for package selection or doctor".into());
    }
    r.coverage.scope_desc = dirs
        .iter()
        .map(|d| d.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Ok(dirs)
}

/// Source and documentation identity come from one resolved Cargo package.
pub struct SignatureCrate {
    pub id: String,
    pub version: String,
    pub name: String,
    pub entry: PathBuf,
}
pub struct SignatureGraph {
    pub crates: Vec<SignatureCrate>,
    pub target: PathBuf,
    /// Rust-visible dependency names (including renames), keyed by consumer ID.
    pub edges: std::collections::BTreeMap<String, Vec<(String, String)>>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum SignatureGraphError {
    Json(json::JsonError),
    Field(String),
}
impl From<String> for SignatureGraphError {
    fn from(value: String) -> Self {
        Self::Field(value)
    }
}
pub fn signature_graph(raw: &str) -> Result<SignatureGraph, SignatureGraphError> {
    let meta = json::parse(raw).map_err(SignatureGraphError::Json)?;
    let target = text(&meta, "target_directory")?.into();
    let mut crates = Vec::new();
    for p in items(&meta, "packages")? {
        let targets = items(p, "targets")?;
        let library = targets.iter().find(|t| {
            t.get("kind").is_some_and(|k| {
                k.items().iter().any(|i| {
                    matches!(
                        i.text(),
                        Some("lib" | "rlib" | "staticlib" | "dylib" | "cdylib" | "proc-macro")
                    )
                })
            })
        });
        if let Some(t) = library.or_else(|| {
            targets.iter().find(|t| {
                t.get("kind")
                    .is_some_and(|k| k.items().iter().any(|i| i.text() == Some("bin")))
            })
        }) {
            crates.push(SignatureCrate {
                id: text(p, "id")?.into(),
                version: text(p, "version")?.into(),
                name: text(t, "name")?.replace('-', "_"),
                entry: text(t, "src_path")?.into(),
            });
        }
    }
    let mut edges = std::collections::BTreeMap::new();
    let resolve = meta
        .get("resolve")
        .ok_or_else(|| "missing resolve graph".to_owned())?;
    for node in items(resolve, "nodes")? {
        let mut deps = Vec::new();
        for dep in items(node, "deps")? {
            deps.push((text(dep, "name")?.into(), text(dep, "pkg")?.into()));
        }
        edges.insert(text(node, "id")?.into(), deps);
    }
    Ok(SignatureGraph {
        crates,
        target,
        edges,
    })
}

#[cfg(test)]
mod signature_tests {
    use super::*;

    #[test]
    fn resolved_ids_separate_git_and_registry_versions_of_one_library() {
        let graph = signature_graph(r#"{
            "target_directory":"/build",
            "packages":[
              {"id":"git+file:///upstream#rev","version":"2.0.0","targets":[{"kind":["lib"],"name":"wire","src_path":"/checkout/custom/lib.rs"}]},
              {"id":"registry+https://index#wire@1.0.0","version":"1.0.0","targets":[{"kind":["lib"],"name":"wire","src_path":"/cache/wire-1/src/lib.rs"}]}
            ],
            "resolve":{"nodes":[{"id":"app","deps":[{"name":"next","pkg":"git+file:///upstream#rev"},{"name":"old","pkg":"registry+https://index#wire@1.0.0"}]}]}}"#).unwrap();
        let edges = &graph.edges["app"];
        for (alias, id) in edges {
            let pkg = graph.crates.iter().find(|p| &p.id == id).unwrap();
            let (version, entry) = if alias == "next" {
                ("2.0.0", "/checkout/custom/lib.rs")
            } else {
                ("1.0.0", "/cache/wire-1/src/lib.rs")
            };
            assert_eq!(pkg.version, version);
            assert_eq!(pkg.entry, Path::new(entry));
        }
        assert_eq!(edges.len(), 2);
        assert!(matches!(
            signature_graph("{"),
            Err(SignatureGraphError::Json(_))
        ));
    }
}
