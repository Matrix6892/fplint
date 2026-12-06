//! Target-scoped parallel compilation and Cargo-managed batched test execution for `fplint review`.
//!
//! Compiles candidate and base in parallel (narrowing conventional packages to the owning
//! targets with `CARGO_INCREMENTAL=0`), caches per-target compile errors so a broken
//! target is never recompiled per test or allowed to poison sibling targets, and executes all
//! changed tests in each binary in parallel `libtest` batches with single-test crash isolation.

use crate::{
    canonical,
    domain::{
        args::Config,
        json,
        review::{
            self, CounterfactualEvidence, CounterfactualKind, ReviewReport, SingleRunOutcome,
            TestLineMap,
        },
    },
    rel_slash,
    verification::Cargo,
    verify_io::TimedOutput,
    BTreeSet, Path, PathBuf,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum TargetSpec {
    Named {
        package: String,
        kind: String,
        name: String,
    },
    WorkspaceDefault,
}

impl TargetSpec {
    fn flags(&self) -> Vec<String> {
        match self {
            Self::Named { kind, .. } if kind == "lib" => vec!["--lib".into()],
            Self::Named { kind, name, .. } => vec![format!("--{kind}"), name.clone()],
            Self::WorkspaceDefault => vec![],
        }
    }

    fn single_args(&self) -> Vec<String> {
        match self {
            Self::Named { package, .. } => {
                let mut args = vec!["--package".into(), package.clone()];
                args.extend(self.flags());
                args
            }
            Self::WorkspaceDefault => vec![],
        }
    }
}

struct CompiledSnapshot {
    test_bins: BTreeSet<TargetSpec>,
    target_errors: BTreeMap<TargetSpec, SingleRunOutcome>,
    fallback_error: Option<SingleRunOutcome>,
}

enum CandidateBuild {
    Ready(CompiledSnapshot),
    CompileFailed(String),
}

struct PackageGroup {
    specs: Vec<TargetSpec>,
    combined_args: Vec<String>,
}

struct TargetPlan {
    owners: BTreeMap<String, BTreeMap<TargetSpec, String>>,
    groups: Vec<PackageGroup>,
    pkg_names: BTreeMap<String, String>,
}

// fplint: allow(struct-lifetime): the review command owns both snapshots until the scoped workers join.
pub(crate) struct RunContext<'a> {
    pub cargo: &'a Cargo,
    pub meta_json: Option<&'a json::Json>,
    pub cand_root: &'a Path,
    pub cand_cwd: &'a Path,
    pub base_root: &'a Path,
    pub base_cwd: &'a Path,
    pub base_sha: &'a str,
    pub cli: &'a Config,
    pub cand_prod_files: &'a BTreeSet<String>,
    pub cand_test_lines: &'a TestLineMap,
    pub base_prod_files: &'a BTreeSet<String>,
    pub base_test_lines: &'a TestLineMap,
}

pub(crate) fn run_counterfactual_fast(
    ctx: &RunContext<'_>,
    changed_tests: &BTreeMap<String, Vec<String>>,
    report: &mut ReviewReport,
) -> Result<(), String> {
    let plan = build_target_plan(ctx, changed_tests)?;

    let (cand_res, base_res) = std::thread::scope(|scope| {
        let base_handle = scope.spawn(|| {
            compile_base_snapshot(ctx.cargo, ctx.base_cwd, ctx.base_root, ctx.cli, &plan)
        });
        let cand_res =
            compile_candidate_snapshot(ctx.cargo, ctx.cand_cwd, ctx.cand_root, ctx.cli, &plan);
        let base_res = match base_handle.join() {
            Ok(res) => res,
            Err(_) => Err("base compilation worker panicked".into()),
        };
        (cand_res, base_res)
    });

    let cand_snap = match cand_res? {
        CandidateBuild::Ready(snap) => snap,
        CandidateBuild::CompileFailed(summary) => {
            report
                .policy_violations
                .push(format!("candidate failed to compile tests: {summary}"));
            return Ok(());
        }
    };
    let base_snap = base_res?;

    let mut listed = BTreeMap::new();
    for target in &cand_snap.test_bins {
        if plan
            .owners
            .values()
            .any(|owners| owners.contains_key(target))
        {
            let names =
                list_single_binary_tests(ctx.cargo, ctx.cand_cwd, ctx.cand_root, ctx.cli, target)?;
            listed.insert(target.clone(), names);
        }
    }
    let (by_target, mut results) =
        resolve_tests_across_targets(&listed, changed_tests, &plan.owners, ctx.base_sha);
    let work: Vec<_> = by_target.into_iter().collect();
    let group_results: Vec<Result<Vec<CounterfactualEvidence>, String>> =
        std::thread::scope(|scope| {
            let handles: Vec<_> = work
                .iter()
                .map(|(cand_bin, names)| {
                    scope.spawn(|| evaluate_target_group(ctx, cand_bin, &base_snap, names, report))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| match h.join() {
                    Ok(res) => res,
                    Err(_) => Err("review target worker panicked".into()),
                })
                .collect()
        });
    for group in group_results {
        results.extend(group?);
    }
    results.sort_by(|a, b| (&a.source_file, &a.test_name).cmp(&(&b.source_file, &b.test_name)));
    report.counterfactual.extend(results);
    Ok(())
}

fn evaluate_target_group(
    ctx: &RunContext<'_>,
    target: &TargetSpec,
    base_snap: &CompiledSnapshot,
    sources: &BTreeMap<String, String>,
    report: &ReviewReport,
) -> Result<Vec<CounterfactualEvidence>, String> {
    let names: Vec<_> = sources.keys().cloned().collect();
    let cand = TestBatch {
        cargo: ctx.cargo,
        cli: ctx.cli,
        target,
        cwd: ctx.cand_cwd,
        root: ctx.cand_root,
        prod_files: ctx.cand_prod_files,
        test_lines: ctx.cand_test_lines,
    };
    let base = TestBatch {
        cwd: ctx.base_cwd,
        root: ctx.base_root,
        prod_files: ctx.base_prod_files,
        test_lines: ctx.base_test_lines,
        ..cand
    };
    let (cand_res, base_res) = std::thread::scope(|scope| {
        let handle = scope.spawn(|| {
            if base_snap.test_bins.contains(target) {
                return base.run_twice(&names);
            }
            let err = base_snap
                .target_errors
                .get(target)
                .or(base_snap.fallback_error.as_ref())
                .cloned()
                .unwrap_or_else(|| {
                    SingleRunOutcome::Inconclusive("test target was not built on base".into())
                });
            Ok(names
                .iter()
                .map(|name| (name.clone(), [err.clone(), err.clone()]))
                .collect())
        });
        let candidate = cand.run_twice(&names);
        let base = handle
            .join()
            .map_err(|_| "base test runner thread panicked".to_owned())?;
        Ok::<_, String>((candidate, base))
    })?;
    let cand_outcomes = cand_res?;
    let base_outcomes = base_res?;

    let mut out = Vec::with_capacity(names.len());
    for (name, source) in sources {
        let mut ev = review::reconcile_counterfactual(
            name,
            ctx.base_sha,
            &cand_outcomes[name],
            &base_outcomes[name],
        );
        ev.source_file.clone_from(source);
        out.push(finalize_evidence(ev, report));
    }
    Ok(out)
}

// fplint: allow(struct-lifetime): this worker borrows one snapshot's paths and test-line map for two runs.
struct TestBatch<'a> {
    cargo: &'a Cargo,
    cwd: &'a Path,
    root: &'a Path,
    cli: &'a Config,
    target: &'a TargetSpec,
    prod_files: &'a BTreeSet<String>,
    test_lines: &'a TestLineMap,
}

impl TestBatch<'_> {
    fn run_twice(
        &self,
        names: &[String],
    ) -> Result<BTreeMap<String, [SingleRunOutcome; 2]>, String> {
        let first = self.run(names)?;
        let retry: Vec<_> = first
            .iter()
            .filter(|(_, result)| {
                !matches!(
                    result,
                    SingleRunOutcome::CompileError(_)
                        | SingleRunOutcome::TimedOut
                        | SingleRunOutcome::Inconclusive(_)
                )
            })
            .map(|(name, _)| name.clone())
            .collect();
        let mut second = self.run(&retry)?;
        Ok(first
            .into_iter()
            .map(|(name, result)| {
                let repeat = second.remove(&name).unwrap_or_else(|| result.clone());
                (name, [result, repeat])
            })
            .collect())
    }
}

fn finalize_evidence(
    mut ev: CounterfactualEvidence,
    report: &ReviewReport,
) -> CounterfactualEvidence {
    if !report.ambiguous_non_rs_changes.is_empty()
        && (ev.kind.is_confirmed_regression() || ev.kind == CounterfactualKind::Inconclusive)
    {
        ev.kind = CounterfactualKind::Inconclusive;
        ev.detail.push_str(&format!(
            " (test input may differ; not overlaid: {})",
            report.ambiguous_non_rs_changes.join(", ")
        ));
    }
    ev
}

fn build_target_plan(
    ctx: &RunContext<'_>,
    changed: &BTreeMap<String, Vec<String>>,
) -> Result<TargetPlan, String> {
    let root = canonical(ctx.cand_root)?;
    let cwd = canonical(ctx.cand_cwd)?;
    let packages = if let Some(model) = ctx.meta_json {
        parse_metadata_packages(model, &root)?
    } else if let Some(single) = discover_conventional_single_package(&cwd, &root)? {
        vec![single]
    } else {
        let output = ctx.cargo.metadata_no_deps(ctx.cand_cwd, ctx.cli)?;
        if !output.success() {
            return Err(output.failure_summary());
        }
        let model = json::parse(std::str::from_utf8(&output.stdout).map_err(|e| e.to_string())?)
            .map_err(|e| format!("invalid Cargo metadata JSON at {}", e.at))?;
        parse_metadata_packages(&model, &root)?
    };

    let pkg_names = packages
        .iter()
        .map(|p| (p.rel_dir.clone(), p.name.clone()))
        .collect();
    let mut owners = BTreeMap::new();
    for file in changed.keys() {
        let path = root.join(file);
        if let Some(pkg) = packages
            .iter()
            .filter(|p| path.starts_with(&p.abs_dir))
            .max_by_key(|p| p.abs_dir.components().count())
        {
            owners.insert(file.clone(), targets_for_file(pkg, &path));
        }
    }

    // Cargo owns workspace/default-member selection, feature gates and explicit target filters.
    // For conventional single packages the owning targets can be compiled in isolation.
    let groups = if ctx.meta_json.is_some() || !ctx.cli.cargo_args.is_empty() {
        vec![PackageGroup {
            specs: vec![TargetSpec::WorkspaceDefault],
            combined_args: if ctx.cli.cargo_args.is_empty() {
                vec!["--tests".into()]
            } else {
                vec![]
            },
        }]
    } else {
        group_specs_by_package(
            owners
                .values()
                .flat_map(|specs| specs.keys().cloned())
                .collect(),
        )
    };
    Ok(TargetPlan {
        groups,
        pkg_names,
        owners,
    })
}

fn discover_conventional_single_package(
    canon_cwd: &Path,
    canon_root: &Path,
) -> Result<Option<MetaPackage>, String> {
    if canon_cwd
        .ancestors()
        .skip(1)
        .any(|p| p.join("Cargo.toml").exists())
    {
        return Ok(None);
    }
    let manifest = canon_cwd.join("Cargo.toml");
    let Ok(src) = std::fs::read_to_string(&manifest) else {
        return Ok(None);
    };
    let Some(meta) =
        crate::domain::metadata::single_package(&manifest, &src, canon_cwd.join("target"))
    else {
        return Ok(None);
    };
    let Some(pkg) = meta.packages.first() else {
        return Ok(None);
    };
    let rel_dir = canon_cwd
        .strip_prefix(canon_root)
        .ok()
        .map(rel_slash)
        .transpose()?
        .unwrap_or_default();
    let mut targets = Vec::new();
    let lib_rs = canon_cwd.join("src/lib.rs");
    if lib_rs.is_file() {
        targets.push(MetaTarget {
            name: pkg.name.replace('-', "_"),
            kinds: vec!["lib".into()],
            src_path: canonical(&lib_rs)?,
        });
    }
    let main_rs = canon_cwd.join("src/main.rs");
    if main_rs.is_file() {
        targets.push(MetaTarget {
            name: pkg.name.clone(),
            kinds: vec!["bin".into()],
            src_path: canonical(&main_rs)?,
        });
    }
    collect_dir_targets(&canon_cwd.join("src/bin"), "bin", &mut targets)?;
    collect_dir_targets(&canon_cwd.join("tests"), "test", &mut targets)?;
    Ok(Some(MetaPackage {
        name: pkg.name.clone(),
        abs_dir: canon_cwd.to_path_buf(),
        rel_dir,
        targets,
    }))
}

fn collect_dir_targets(dir: &Path, kind: &str, out: &mut Vec<MetaTarget>) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().is_some_and(|e| e == "rs") {
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                out.push(MetaTarget {
                    name: stem.to_owned(),
                    kinds: vec![kind.to_owned()],
                    src_path: canonical(&path)?,
                });
            }
        } else if path.is_dir() {
            let main = path.join("main.rs");
            if main.is_file() {
                if let Some(stem) = path.file_name().and_then(|s| s.to_str()) {
                    out.push(MetaTarget {
                        name: stem.to_owned(),
                        kinds: vec![kind.to_owned()],
                        src_path: canonical(&main)?,
                    });
                }
            }
        }
    }
    Ok(())
}

struct MetaTarget {
    name: String,
    kinds: Vec<String>,
    src_path: PathBuf,
}

struct MetaPackage {
    name: String,
    abs_dir: PathBuf,
    rel_dir: String,
    targets: Vec<MetaTarget>,
}

fn parse_metadata_packages(
    model: &json::Json,
    canon_root: &Path,
) -> Result<Vec<MetaPackage>, String> {
    let mut out = Vec::new();
    let Some(pkgs) = model.get("packages") else {
        return Ok(out);
    };
    for pkg in pkgs.items() {
        let Some(name) = pkg.get("name").and_then(json::Json::text) else {
            continue;
        };
        let Some(manifest_str) = pkg.get("manifest_path").and_then(json::Json::text) else {
            continue;
        };
        let Ok(manifest) = canonical(Path::new(manifest_str)) else {
            continue;
        };
        let Some(abs_dir) = manifest.parent() else {
            continue;
        };
        let rel_dir = abs_dir
            .strip_prefix(canon_root)
            .ok()
            .map(rel_slash)
            .transpose()?
            .unwrap_or_default();
        let mut targets = Vec::new();
        if let Some(t_arr) = pkg.get("targets") {
            for t in t_arr.items() {
                let Some(t_name) = t.get("name").and_then(json::Json::text) else {
                    continue;
                };
                let Some(src_str) = t.get("src_path").and_then(json::Json::text) else {
                    continue;
                };
                let Ok(src_path) = canonical(Path::new(src_str)) else {
                    continue;
                };
                let kinds: Vec<String> = t
                    .get("kind")
                    .map(json::Json::items)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(json::Json::text)
                    .map(str::to_owned)
                    .collect();
                targets.push(MetaTarget {
                    name: t_name.to_owned(),
                    kinds,
                    src_path,
                });
            }
        }
        out.push(MetaPackage {
            name: name.to_owned(),
            abs_dir: abs_dir.to_path_buf(),
            rel_dir,
            targets,
        });
    }
    Ok(out)
}

fn is_lib_kind(kind: &str) -> bool {
    matches!(
        kind,
        "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro"
    )
}

// Match libtest's full module path. A suffix-only match could execute an unrelated
// test when the actual definition is feature-gated or uses a custom module layout.
fn targets_for_file(pkg: &MetaPackage, path: &Path) -> BTreeMap<TargetSpec, String> {
    let exact = pkg.targets.iter().any(|t| t.src_path == path);
    pkg.targets
        .iter()
        .filter_map(|t| {
            let kinds: Vec<_> = t.kinds.iter().map(String::as_str).collect();
            let kind = normalized_target_kind(&kinds);
            if kind == "other" {
                return None;
            }
            let prefix = if t.src_path == path {
                String::new()
            } else {
                if exact {
                    return None;
                }
                let relative = path
                    .strip_prefix(t.src_path.parent()?)
                    .ok()?
                    .with_extension("");
                let mut components: Vec<_> =
                    relative.iter().map(|c| c.to_str()).collect::<Option<_>>()?;
                if components.last() == Some(&"mod") {
                    components.pop();
                }
                components.join("::")
            };
            Some((
                TargetSpec::Named {
                    package: pkg.name.clone(),
                    kind: kind.into(),
                    name: t.name.clone(),
                },
                prefix,
            ))
        })
        .collect()
}

fn group_specs_by_package(specs: BTreeSet<TargetSpec>) -> Vec<PackageGroup> {
    let mut by_package = BTreeMap::<String, Vec<TargetSpec>>::new();
    for spec in specs {
        if let TargetSpec::Named { package, .. } = &spec {
            by_package.entry(package.clone()).or_default().push(spec);
        }
    }
    by_package
        .into_iter()
        .map(|(package, specs)| {
            let mut combined_args = vec!["--package".into(), package];
            combined_args.extend(specs.iter().flat_map(TargetSpec::flags));
            PackageGroup {
                specs,
                combined_args,
            }
        })
        .collect()
}

fn compile_candidate_snapshot(
    cargo: &Cargo,
    cwd: &Path,
    root: &Path,
    cli: &Config,
    plan: &TargetPlan,
) -> Result<CandidateBuild, String> {
    let target_dir = cargo.target_dir_for(root);
    let mut snap = CompiledSnapshot {
        test_bins: BTreeSet::new(),
        target_errors: BTreeMap::new(),
        fallback_error: None,
    };
    for group in &plan.groups {
        let out = cargo.compile_targets(cwd, root, cli, &group.combined_args)?;
        if !out.success() {
            return Ok(CandidateBuild::CompileFailed(out.failure_summary()));
        }
        absorb_compiled_artifacts(root, &target_dir, &out.stdout, &plan.pkg_names, &mut snap)?;
    }
    Ok(CandidateBuild::Ready(snap))
}

fn compile_base_snapshot(
    cargo: &Cargo,
    cwd: &Path,
    root: &Path,
    cli: &Config,
    plan: &TargetPlan,
) -> Result<CompiledSnapshot, String> {
    let target_dir = cargo.target_dir_for(root);
    let mut snap = CompiledSnapshot {
        test_bins: BTreeSet::new(),
        target_errors: BTreeMap::new(),
        fallback_error: None,
    };
    for group in &plan.groups {
        let out = cargo.compile_targets(cwd, root, cli, &group.combined_args)?;
        if out.success() {
            absorb_compiled_artifacts(root, &target_dir, &out.stdout, &plan.pkg_names, &mut snap)?;
            continue;
        }
        if group.specs.len() <= 1 {
            let err = build_failure_outcome(&out);
            for spec in &group.specs {
                if *spec == TargetSpec::WorkspaceDefault {
                    snap.fallback_error = Some(err.clone());
                } else {
                    snap.target_errors.insert(spec.clone(), err.clone());
                }
            }
            continue;
        }
        for spec in &group.specs {
            let single = cargo.compile_targets(cwd, root, cli, &spec.single_args())?;
            if single.success() {
                absorb_compiled_artifacts(
                    root,
                    &target_dir,
                    &single.stdout,
                    &plan.pkg_names,
                    &mut snap,
                )?;
            } else {
                snap.target_errors
                    .insert(spec.clone(), build_failure_outcome(&single));
            }
        }
    }
    Ok(snap)
}

fn build_failure_outcome(out: &TimedOutput) -> SingleRunOutcome {
    if out.timed_out {
        return SingleRunOutcome::TimedOut;
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    SingleRunOutcome::CompileError(review::extract_compile_error(&stderr))
}

fn absorb_compiled_artifacts(
    root: &Path,
    target_dir: &Path,
    stdout: &[u8],
    pkg_names: &BTreeMap<String, String>,
    snap: &mut CompiledSnapshot,
) -> Result<(), String> {
    let canon_root = canonical(root)?;
    let canon_target = canonical(target_dir)?;
    let text = std::str::from_utf8(stdout).map_err(|e| e.to_string())?;
    for line in text.lines() {
        let Ok(record) = json::parse(line) else {
            continue;
        };
        if record.get("reason").and_then(json::Json::text) != Some("compiler-artifact") {
            continue;
        }
        let Some(exec_str) = record.get("executable").and_then(json::Json::text) else {
            continue;
        };
        let Ok(exe) = canonical(Path::new(exec_str)) else {
            continue;
        };
        if exe.strip_prefix(&canon_target).is_err() {
            continue;
        }
        let Some(target) = record.get("target") else {
            continue;
        };
        let Some(t_name) = target.get("name").and_then(json::Json::text) else {
            continue;
        };
        let kinds: Vec<&str> = target
            .get("kind")
            .map(json::Json::items)
            .unwrap_or(&[])
            .iter()
            .filter_map(json::Json::text)
            .collect();
        let is_test_profile = record
            .get("profile")
            .and_then(|p| p.get("test"))
            .is_some_and(json::Json::is_true);
        if !is_test_profile {
            continue;
        }
        let Some(manifest_str) = record.get("manifest_path").and_then(json::Json::text) else {
            continue;
        };
        let Ok(manifest) = canonical(Path::new(manifest_str)) else {
            continue;
        };
        let Some(pkg_dir) = manifest.parent() else {
            continue;
        };
        let Ok(rel_path) = pkg_dir.strip_prefix(&canon_root) else {
            continue;
        };
        let rel_pkg_dir = rel_slash(rel_path)?;
        let kind = normalized_target_kind(&kinds);
        if let Some(package) = pkg_names.get(&rel_pkg_dir) {
            if kind != "other" {
                snap.test_bins.insert(TargetSpec::Named {
                    package: package.clone(),
                    kind: kind.into(),
                    name: t_name.into(),
                });
            }
        }
    }
    Ok(())
}

fn normalized_target_kind(kinds: &[&str]) -> &'static str {
    if kinds.contains(&"test") {
        "test"
    } else if kinds.contains(&"bin") {
        "bin"
    } else if kinds.iter().any(|k| is_lib_kind(k)) {
        "lib"
    } else if kinds.contains(&"example") {
        "example"
    } else if kinds.contains(&"bench") {
        "bench"
    } else {
        "other"
    }
}

fn list_single_binary_tests(
    cargo: &Cargo,
    cwd: &Path,
    root: &Path,
    cli: &Config,
    target: &TargetSpec,
) -> Result<BTreeSet<String>, String> {
    let out = cargo.run_cargo_test_batch(cwd, root, cli, &target.single_args(), &["--list"])?;
    if !out.success() {
        return Err(format!(
            "listing tests for {target:?}: {}",
            out.failure_summary()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(stdout
        .lines()
        .filter_map(|l| l.strip_suffix(": test"))
        .map(str::to_owned)
        .collect())
}

type TargetTests = BTreeMap<TargetSpec, BTreeMap<String, String>>;

fn resolve_tests_across_targets(
    listed: &BTreeMap<TargetSpec, BTreeSet<String>>,
    changed: &BTreeMap<String, Vec<String>>,
    owners: &BTreeMap<String, BTreeMap<TargetSpec, String>>,
    base_sha: &str,
) -> (TargetTests, Vec<CounterfactualEvidence>) {
    let mut by_target = TargetTests::new();
    let mut unresolved = Vec::new();
    for (file, changed_names) in changed {
        for name in changed_names {
            let mut hits = Vec::new();
            for (key, prefix) in owners.get(file).into_iter().flatten() {
                let expected = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}::{name}")
                };
                if listed
                    .get(key)
                    .is_some_and(|names| names.contains(&expected))
                {
                    hits.push((key, expected));
                }
            }
            if let [(key, actual)] = hits.as_slice() {
                by_target
                    .entry((*key).clone())
                    .or_default()
                    .insert(actual.clone(), file.clone());
                continue;
            }
            let (detail, runs) = if hits.is_empty() {
                (format!("no matching libtest path for '{name}' in the selected Cargo targets (check features, target selection, or custom module paths)"), "not registered")
            } else {
                let labels: Vec<_> = hits
                    .iter()
                    .map(|(key, _)| key.single_args().join(" "))
                    .collect();
                (
                    format!(
                        "test '{name}' matched multiple Cargo targets: {}",
                        labels.join(", ")
                    ),
                    "ambiguous",
                )
            };
            unresolved.push(CounterfactualEvidence {
                source_file: file.clone(),
                test_name: name.clone(),
                kind: CounterfactualKind::Inconclusive,
                base_sha: base_sha.to_owned(),
                location: None,
                detail,
                runs: runs.into(),
            });
        }
    }
    (by_target, unresolved)
}

impl TestBatch<'_> {
    fn run(&self, names: &[String]) -> Result<BTreeMap<String, SingleRunOutcome>, String> {
        if names.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut args: Vec<&str> = Vec::with_capacity(names.len() + 3);
        args.extend(["--exact", "--format", "pretty"]);
        args.extend(names.iter().map(String::as_str));

        let invoke = |args: &[&str]| {
            self.cargo.run_cargo_test_batch(
                self.cwd,
                self.root,
                self.cli,
                &self.target.single_args(),
                args,
            )
        };
        let out = invoke(&args)?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let mut parsed = if names.len() == 1 {
            let one = review::parse_test_run(
                &names[0],
                out.timed_out,
                out.success(),
                &stdout,
                &stderr,
                self.prod_files,
                self.test_lines,
            );
            BTreeMap::from([(names[0].clone(), one)])
        } else {
            review::parse_batch_test_run(
                names,
                out.timed_out,
                out.success(),
                &stdout,
                &stderr,
                self.prod_files,
                self.test_lines,
            )
        };

        let missing: Vec<&String> = names.iter().filter(|n| !parsed.contains_key(*n)).collect();
        if missing.is_empty() {
            return Ok(parsed);
        }
        for name in missing {
            let single_args = ["--exact", "--format", "pretty", name.as_str()];
            let single_out = invoke(&single_args)?;
            let s_stdout = String::from_utf8_lossy(&single_out.stdout);
            let s_stderr = String::from_utf8_lossy(&single_out.stderr);
            let outcome = review::parse_test_run(
                name,
                single_out.timed_out,
                single_out.success(),
                &s_stdout,
                &s_stderr,
                self.prod_files,
                self.test_lines,
            );
            parsed.insert(name.clone(), outcome);
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_only_accepts_the_full_name_in_the_owning_targets() {
        let target = |kind: &str| TargetSpec::Named {
            package: "sample".into(),
            kind: kind.into(),
            name: "sample".into(),
        };
        let lib = target("lib");
        let bin = target("bin");
        let cases = BTreeSet::from(["a::unique".into(), "a::shared".into(), "b::missing".into()]);
        let listed = BTreeMap::from([
            (lib.clone(), cases),
            (bin.clone(), BTreeSet::from(["a::shared".into()])),
        ]);
        let owners = BTreeMap::from([(
            "src/a.rs".into(),
            BTreeMap::from([(bin, "a".into()), (lib.clone(), "a".into())]),
        )]);
        let changed = BTreeMap::from([(
            "src/a.rs".into(),
            vec!["unique".into(), "shared".into(), "missing".into()],
        )]);
        let (resolved, unresolved) =
            resolve_tests_across_targets(&listed, &changed, &owners, "abc1234");
        assert_eq!(resolved[&lib]["a::unique"], "src/a.rs");
        assert!(unresolved
            .iter()
            .any(|e| e.test_name == "shared" && e.runs == "ambiguous"));
        assert!(unresolved
            .iter()
            .any(|e| e.test_name == "missing" && e.runs == "not registered"));
    }
}
