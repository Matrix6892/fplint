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
    pub lib_name: Option<String>,
    pub path_dependencies: Vec<(PathBuf, Option<String>)>,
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
        let mut path_dependencies = Vec::new();
        for dep in items(pkg, "dependencies")? {
            match dep.get("kind") {
                Some(Json::Null) => {
                    dependencies.push(text(dep, "name")?.into());
                    if let Some(path) = dep.get("path").and_then(Json::text) {
                        path_dependencies.push((PathBuf::from(path), dep.get("rename").and_then(Json::text).map(str::to_owned)));
                    }
                }
                Some(Json::Str(kind)) if kind == "dev" || kind == "build" => {}
                _ => return Err("metadata: invalid dependency kind".into()),
            }
        }
        let mut source_roots = Vec::new();
        let mut lib_name = None;
        for target in items(pkg, "targets")? {
            let kinds = items(target, "kind")?;
            if kinds.iter().any(|k| matches!(k.text(), Some("lib" | "rlib" | "proc-macro"))) {
                lib_name = target.get("name").and_then(Json::text).map(str::to_owned);
            }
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
            lib_name,
            path_dependencies,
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

/// Read the conventional package layout. Defer more expressive TOML to Cargo.
pub fn single_package(
    manifest: &Path,
    src: &str,
    target_directory: PathBuf,
) -> Option<WorkspaceMeta> {
    let root = manifest.parent()?;
    let mut section = "";
    if !root.join("src/lib.rs").is_file() && !root.join("src/main.rs").is_file() {
        return None;
    }
    let mut sections = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeSet::new();
    let mut name = None;
    let mut dependencies = Vec::new();
    for line in src.lines() {
        let line = line.split('#').next()?.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            section = line.strip_prefix('[')?.strip_suffix(']')?.trim();
            if !sections.insert(section)
                || !matches!(
                    section,
                    "package" | "dependencies" | "dev-dependencies" | "build-dependencies" | "workspace"
                )
            {
                return None;
            }
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim();
        let value = value.trim();
        if !keys.insert((section, key)) {
            return None;
        }
        if section == "package" {
            if !matches!(
                key,
                "name" | "version" | "edition" | "description" | "license" | "license-file"
            ) {
                return None;
            }
            let value = quoted(value)?;
            match key {
                "name" if package_name(value) => name = Some(value.to_owned()),
                "edition" if matches!(value, "2015" | "2018" | "2021" | "2024") => {}
                "version" if plain_version(value, 3) && value.split('.').count() == 3 => {}
                "license" | "license-file" | "description" => {}
                _ => return None,
            }
        } else {
            // Cargo owns inline tables, renamed dependencies and extended TOML syntax.
            if matches!(section, "" | "workspace") || !package_name(key) {
                return None;
            }
            if !plain_version(quoted(value)?, 3) { return None; }
            if section == "dependencies" {
                dependencies.push(key.to_owned());
            }
        }
    }
    let name = name?;
    let mut source_roots = vec![root.join("src")];
    if root.join("build.rs").is_file() {
        source_roots.push(root.join("build.rs"));
    }
    Some(WorkspaceMeta {
        workspace_root: root.into(),
        default_members: vec![name.clone()],
        target_directory,
        packages: vec![Package {
            id: name.clone(),
            lib_name: root.join("src/lib.rs").is_file().then(|| name.replace('-', "_")),
            path_dependencies: Vec::new(),
            name,
            manifest_path: manifest.into(),
            root_dir: root.into(),
            dependencies,
            source_roots,
        }],
    })
}

fn plain_version(value: &str, max_parts: usize) -> bool {
    value.split('.').count() <= max_parts && value.split('.').all(|n| {
        n.bytes().all(|b| b.is_ascii_digit()) && (n == "0" || !n.starts_with('0')) && n.parse::<u64>().is_ok()
    })
}

fn package_name(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_alphabetic()) &&
        value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn quoted(value: &str) -> Option<&str> {
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let text = value.strip_prefix(quote)?.strip_suffix(quote)?;
    (!text.contains([quote, char::from(92)])).then_some(text)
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
        .map(
            |d| match meta.and_then(|m| d.strip_prefix(&m.workspace_root).ok()) {
                Some(rel) if rel.as_os_str().is_empty() => ".".into(),
                Some(rel) => rel.display().to_string(),
                None => d.display().to_string(),
            },
        )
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

// SHA-256 (FIPS 180-4) for validating cached Cargo inputs without a subprocess.
pub fn sha256(input: &[u8]) -> Option<String> {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut padded = input.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    let bits = u64::try_from(input.len()).ok()?.checked_mul(8)?;
    padded.extend_from_slice(&bits.to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (slot, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let x = w[i - 15];
            let y = w[i - 2];
            w[i] = w[i - 16]
                .wrapping_add(x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3))
                .wrapping_add(w[i - 7])
                .wrapping_add(y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10));
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for (k, word) in K.iter().zip(w) {
            let t = h
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(*k)
                .wrapping_add(word);
            let u = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
                .wrapping_add((a & b) ^ (a & c) ^ (b & c));
            [a, b, c, d, e, f, g, h] = [t.wrapping_add(u), a, b, c, d.wrapping_add(t), e, f, g];
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    Some(state.iter().map(|word| format!("{word:08x}")).collect())
}

#[cfg(test)]
mod digest_tests {
    #[test]
    fn sha256_padding_and_multiple_blocks() {
        assert_eq!(
            super::sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            super::sha256(&[b'a'; 64]).unwrap(),
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"
        );
    }
}
