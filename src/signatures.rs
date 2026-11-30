use crate::{
    checked,
    domain::{
        json::{self, Json},
        repair,
    },
    Path, PathBuf, Process,
};
use std::{collections::BTreeSet, fs};

fn names(message: &repair::RustcMessage) -> Vec<&str> {
    match message.code.as_deref() {
        Some("E0599" | "E0433" | "E0425") => {
            message.message.split('`').nth(1).into_iter().collect()
        }
        Some("E0308") => message
            .spans
            .iter()
            .filter_map(|s| s.label.as_deref())
            .flat_map(|l| l.split('`').skip(1).step_by(2))
            .collect(),
        _ => Vec::new(),
    }
}
pub fn enrich(
    packet: &mut String,
    messages: &[repair::RustcMessage],
    manifest: Option<&Path>,
    budget: usize,
) {
    let Some(manifest) = manifest else { return };
    let Some(msg) = messages.first() else { return };
    let symbols = names(msg);
    if symbols.is_empty() {
        return;
    }
    let Ok(raw) = checked(
        Process::new("cargo")
            .args([
                "metadata",
                "--offline",
                "--format-version",
                "1",
                "--manifest-path",
            ])
            .arg(manifest),
    ) else {
        return;
    };
    let Ok(meta) = json::parse(&raw) else { return };
    let nodes = meta
        .get("resolve")
        .and_then(|r| r.get("nodes"))
        .map(Json::items)
        .unwrap_or_default();
    let deps = nodes
        .iter()
        .find(|n| n.get("id").and_then(Json::text) == msg.package_id.as_deref())
        .and_then(|n| n.get("dependencies"))
        .map(Json::items)
        .unwrap_or_default();
    let ids: BTreeSet<_> = deps.iter().filter_map(Json::text).collect();
    let mut files = Vec::new();
    for pkg in meta.get("packages").map(Json::items).unwrap_or_default() {
        if pkg
            .get("id")
            .and_then(Json::text)
            .is_some_and(|id| ids.contains(id))
        {
            if let Some(root) = pkg
                .get("manifest_path")
                .and_then(Json::text)
                .and_then(|p| Path::new(p).parent())
            {
                sources(root.join("src"), &mut files);
            }
        }
    }
    for symbol in symbols {
        for sig in repair::lookup_symbol_signatures(symbol, &files) {
            if packet.chars().count() + sig.chars().count() < budget.saturating_mul(4) {
                packet.push('\n');
                packet.push_str(&sig);
            }
        }
    }
}
fn sources(root: PathBuf, files: &mut Vec<(String, String)>) {
    let mut dirs = vec![root];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ty) = entry.file_type() else { continue };
            let path = entry.path();
            if ty.is_dir() {
                dirs.push(path)
            } else if ty.is_file() && path.extension().is_some_and(|e| e == "rs") {
                if let Ok(src) = fs::read_to_string(&path) {
                    files.push((path.display().to_string(), src));
                }
            }
        }
    }
}
