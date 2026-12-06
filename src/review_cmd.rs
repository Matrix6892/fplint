//! Diff-centric patch review orchestration for `fplint review`.
//!
//! Materializes the real `<base>` git tree into an isolated sandbox, overlays only
//! declared test code and test fixtures, runs changed/new tests 2/2 on both
//! candidate and base, and classifies failure causes without trusting raw exit codes.

use crate::{
    canonical, checked, collect_files, context_cmd,
    domain::{
        args::{Action, Config, Flag, Scope},
        diff,
        graph::{FnNode, ProjectGraph},
        mutate,
        review::{
            self, ChangedSymbol, CounterfactualEvidence, CounterfactualKind, OverlayRecord,
            ReviewReport, SymbolChange, TestEditRecord, TestLineMap,
        },
        seal::SealManifest,
    },
    is_skipped_graph_path, rel_slash,
    review_runner::{self, RunContext},
    settings,
    verification::Cargo,
    verify_io::{copy_dir, copy_index, copy_tree, Sandbox},
    workspace, BTreeSet, ExitCode, Path, PathBuf, Process, Settings, WorkspaceMeta,
};
use std::{collections::BTreeMap, fs, io::Write};

pub fn run(cli: &Config) -> ExitCode {
    let budget = cli.budget.unwrap_or(200);
    let full = cli.flags.contains(&Flag::Full);
    let mut report = match execute(cli) {
        Ok(r) => r,
        Err(err) => {
            let mut r = ReviewReport::default();
            r.errors.push(err);
            r
        }
    };
    report.compute_next_action();
    let output = report.render(&cli.format, budget, full);
    if let Err(e) = std::io::stdout().lock().write_all(output.as_bytes()) {
        eprintln!("fplint: {e}");
        return ExitCode::from(2);
    }
    ExitCode::from(report.verdict().exit_code())
}

#[derive(Debug, Clone)]
enum CandidateSource {
    Worktree,
    Index,
    Commit(String),
}

struct ReviewRange {
    base_sha: String,
    head_sha: Option<String>,
    candidate: CandidateSource,
    candidate_label: String,
    range_desc: String,
}

struct RsChange {
    old_src: Option<String>,
    new_src: Option<String>,
    hunks: Vec<diff::HunkRange>,
}

struct DiffBundle {
    changed_files: Vec<String>,
    rs_changes: BTreeMap<String, RsChange>,
    test_fixtures: Vec<String>,
    ambiguous_non_rs: Vec<String>,
}

fn execute(cli: &Config) -> Result<ReviewReport, String> {
    let cwd = canonical(&std::env::current_dir().map_err(|e| e.to_string())?)?;
    let repo_root = cwd
        .ancestors()
        .find(|p| p.join(".git").exists())
        .ok_or("fplint review requires a git repository")?
        .to_path_buf();
    let sub_rel = cwd
        .strip_prefix(&repo_root)
        .unwrap_or(Path::new(""))
        .to_path_buf();
    let spec = match &cli.action {
        Action::Review(spec) => spec.as_deref(),
        Action::Check
        | Action::Doctor
        | Action::Init
        | Action::Verify
        | Action::Stats(_)
        | Action::Seal(_)
        | Action::Obligations
        | Action::Map
        | Action::Context(_)
        | Action::Graph(_) => return Err("unsupported review action".into()),
    };
    let range = resolve_range(&repo_root, cli, spec)?;
    let bundle = collect_diff_entries(&repo_root, &range, cli)?;
    let sandbox = Sandbox::new().map_err(|e| e.to_string())?;
    if sandbox.0.starts_with(&repo_root) {
        return Err("temporary directory is inside workspace".into());
    }
    let candidate = sandbox.0.join("candidate");
    fs::create_dir(&candidate).map_err(|e| e.to_string())?;
    let snapshot = match &range.candidate {
        CandidateSource::Worktree => repo_root.as_path(),
        CandidateSource::Commit(head) => {
            copy_tree(&repo_root, head, &candidate)?;
            &candidate
        }
        CandidateSource::Index => {
            copy_index(&repo_root, &candidate)?;
            &candidate
        }
    };
    let project = snapshot.join(&sub_rel);
    let settings_root = if project.join("fplint.toml").is_file() {
        project.as_path()
    } else {
        snapshot
    };
    let s = settings(settings_root, cli)?;
    let policy_source = if settings_root.join("fplint.toml").is_file() {
        let path = settings_root.join("fplint.toml");
        let rel = path.strip_prefix(snapshot).map_err(|e| e.to_string())?;
        format!(
            "{}:{}",
            range.head_sha.as_ref().unwrap_or(&range.candidate_label),
            rel_slash(rel)?
        )
    } else {
        "builtin".into()
    };
    let cargo_toml = project.join("Cargo.toml");
    let root_cargo = snapshot.join("Cargo.toml");
    let manifest_path = if cargo_toml.is_file() {
        Some(cargo_toml)
    } else if root_cargo.is_file() {
        Some(root_cargo)
    } else {
        None
    };
    let meta = manifest_path.as_deref().and_then(|m| workspace(m).ok());

    let mut report = ReviewReport {
        base_sha: range.base_sha.clone(),
        head_sha: range.head_sha.clone(),
        candidate_label: range.candidate_label.clone(),
        range_desc: range.range_desc.clone(),
        policy_source,
        changed_files: bundle.changed_files.clone(),
        ambiguous_non_rs_changes: bundle.ambiguous_non_rs.clone(),
        ..ReviewReport::default()
    };

    let test_modules =
        analyze_symbols_and_tests(snapshot, &bundle, &s, meta.as_ref(), cli, &mut report)?;

    run_counterfactual_review(
        &repo_root,
        &sandbox.0,
        &sub_rel,
        &range,
        &TestOverlay::from_changes(bundle, &test_modules),
        cli,
        &mut report,
    )?;

    apply_review_policy(cli, &mut report);
    Ok(report)
}

fn git_cmd(repo_root: &Path) -> Process {
    let mut cmd = Process::new("git");
    cmd.current_dir(repo_root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    cmd
}

fn resolve_commit(repo_root: &Path, rev: &str) -> Result<String, String> {
    let mut cmd = git_cmd(repo_root);
    cmd.args(["rev-parse", "--verify", &format!("{rev}^{{commit}}")]);
    checked(&mut cmd).map(|s| s.trim().to_owned())
}

fn resolve_range(
    repo_root: &Path,
    cli: &Config,
    spec: Option<&str>,
) -> Result<ReviewRange, String> {
    if let Some(target) = &cli.merge_base {
        let head_sha = resolve_commit(repo_root, "HEAD")?;
        let mut mb = git_cmd(repo_root);
        mb.args(["merge-base", target, &head_sha]);
        let base_sha = checked(&mut mb)?.trim().to_owned();
        let range_desc = format!("{}..{}", short(&base_sha), short(&head_sha));
        return Ok(ReviewRange {
            base_sha,
            head_sha: Some(head_sha.clone()),
            candidate: CandidateSource::Commit(head_sha),
            candidate_label: "COMMIT".into(),
            range_desc,
        });
    }
    if let Some(raw) = spec {
        if let Some((left, right)) = raw.split_once("...") {
            let l = if left.is_empty() { "HEAD" } else { left };
            let r = if right.is_empty() { "HEAD" } else { right };
            let head_sha = resolve_commit(repo_root, r)?;
            let mut mb = git_cmd(repo_root);
            mb.args(["merge-base", l, &head_sha]);
            let base_sha = checked(&mut mb)?.trim().to_owned();
            let range_desc = format!("{}..{}", short(&base_sha), short(&head_sha));
            return Ok(ReviewRange {
                base_sha,
                head_sha: Some(head_sha.clone()),
                candidate: CandidateSource::Commit(head_sha),
                candidate_label: "COMMIT".into(),
                range_desc,
            });
        }
        if let Some((left, right)) = raw.split_once("..") {
            let l = if left.is_empty() { "HEAD" } else { left };
            let r = if right.is_empty() { "HEAD" } else { right };
            let base_sha = resolve_commit(repo_root, l)?;
            let head_sha = resolve_commit(repo_root, r)?;
            let range_desc = format!("{}..{}", short(&base_sha), short(&head_sha));
            return Ok(ReviewRange {
                base_sha,
                head_sha: Some(head_sha.clone()),
                candidate: CandidateSource::Commit(head_sha),
                candidate_label: "COMMIT".into(),
                range_desc,
            });
        }
    }
    let base_ref = spec.unwrap_or(&cli.base);
    let base_sha = resolve_commit(repo_root, base_ref)?;
    let (candidate, label) = if cli.scope == Scope::Staged {
        (CandidateSource::Index, "INDEX")
    } else {
        (CandidateSource::Worktree, "WORKTREE")
    };
    let range_desc = format!("{}..{label}", short(&base_sha));
    Ok(ReviewRange {
        base_sha,
        head_sha: None,
        candidate,
        candidate_label: label.into(),
        range_desc,
    })
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

fn collect_diff_entries(
    repo_root: &Path,
    range: &ReviewRange,
    cli: &Config,
) -> Result<DiffBundle, String> {
    let base_args: Vec<&str> = match &range.candidate {
        CandidateSource::Commit(head) => vec![&range.base_sha, head],
        CandidateSource::Index => vec!["--cached", &range.base_sha],
        CandidateSource::Worktree => vec![&range.base_sha],
    };
    let mut patch_cmd = git_cmd(repo_root);
    patch_cmd
        .args([
            "diff",
            "--no-ext-diff",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "-U0",
            "--no-renames",
        ])
        .args(&base_args);
    let patch_text = checked(&mut patch_cmd)?;

    let mut names_cmd = git_cmd(repo_root);
    names_cmd
        .args(["diff", "--name-only", "--no-renames", "-z"])
        .args(&base_args);
    let names_raw = checked(&mut names_cmd)?;

    let mut all_paths: BTreeSet<String> = names_raw
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();
    if matches!(range.candidate, CandidateSource::Worktree) {
        let mut untracked = git_cmd(repo_root);
        untracked.args(["ls-files", "--others", "--exclude-standard", "-z"]);
        let raw = checked(&mut untracked)?;
        for path in raw.split_terminator('\0') {
            all_paths.insert(path.to_owned());
        }
    }

    let declared_inputs = normalize_declared_inputs(repo_root, &cli.test_inputs, &range.candidate)?;
    let mut hunks_by_file = BTreeMap::new();
    for fc in diff::parse_unified_diff(&patch_text) {
        if let Some(name) = fc.new_path.or(fc.old_path) {
            hunks_by_file.insert(name, fc.hunks);
        }
    }

    let mut rs_changes = BTreeMap::new();
    let mut test_fixtures = Vec::new();
    let mut ambiguous_non_rs = Vec::new();
    let mut changed_files = Vec::new();

    for path in &all_paths {
        if path.starts_with(".fplint-") {
            continue;
        }
        changed_files.push(path.clone());
        if path.ends_with(".rs") {
            let old_src = read_git_file(repo_root, &range.base_sha, path)?;
            let new_src = read_candidate_file(repo_root, &range.candidate, path)?;
            let hunks = hunks_by_file.remove(path).unwrap_or_else(|| {
                vec![diff::HunkRange {
                    old_start: 1,
                    old_count: old_src.as_ref().map_or(0, |s| s.lines().count()),
                    new_start: 1,
                    new_count: new_src.as_ref().map_or(0, |s| s.lines().count()),
                }]
            });
            rs_changes.insert(
                path.clone(),
                RsChange {
                    old_src,
                    new_src,
                    hunks,
                },
            );
        } else if is_declared_test_fixture(path, &declared_inputs) {
            test_fixtures.push(path.clone());
        } else if !is_ignorable_doc_or_meta(path) {
            ambiguous_non_rs.push(path.clone());
        }
    }
    for decl in &declared_inputs {
        if !test_fixtures.contains(decl) && !decl.ends_with(".rs") {
            test_fixtures.push(decl.clone());
        }
    }
    test_fixtures.sort();
    test_fixtures.dedup();
    Ok(DiffBundle {
        changed_files,
        rs_changes,
        test_fixtures,
        ambiguous_non_rs,
    })
}

fn normalize_declared_inputs(
    repo_root: &Path,
    raw_inputs: &[String],
    candidate: &CandidateSource,
) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    for raw in raw_inputs {
        let norm = raw.replace('\\', "/");
        let norm = norm.strip_prefix("./").unwrap_or(&norm).to_owned();
        if Path::new(&norm).is_absolute()
            || Path::new(&norm)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(format!(
                "declared --test-input `{norm}` must be a repo-relative path"
            ));
        }
        if !candidate_path_exists(repo_root, candidate, &norm)? {
            return Err(format!(
                "declared --test-input `{norm}` does not exist in candidate"
            ));
        }
        out.insert(norm);
    }
    Ok(out)
}

fn candidate_path_exists(
    repo_root: &Path,
    candidate: &CandidateSource,
    rel: &str,
) -> Result<bool, String> {
    match candidate {
        CandidateSource::Worktree => Ok(repo_root.join(rel).is_file()),
        CandidateSource::Index => {
            let out = git_cmd(repo_root)
                .args(["cat-file", "-e", &format!(":{rel}")])
                .output()
                .map_err(|e| e.to_string())?;
            Ok(out.status.success())
        }
        CandidateSource::Commit(sha) => {
            let out = git_cmd(repo_root)
                .args(["cat-file", "-e", &format!("{sha}:{rel}")])
                .output()
                .map_err(|e| e.to_string())?;
            Ok(out.status.success())
        }
    }
}

fn is_declared_test_fixture(path: &str, declared: &BTreeSet<String>) -> bool {
    declared.contains(path) || path.starts_with("tests/") || path.contains("/tests/")
}

fn is_ignorable_doc_or_meta(path: &str) -> bool {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    path.ends_with(".md")
        || path.starts_with("docs/")
        || file_name.starts_with("LICENSE")
        || file_name.starts_with("CHANGELOG")
        || matches!(file_name, ".gitignore" | ".gitattributes" | ".editorconfig")
}

fn read_git_file(repo_root: &Path, rev: &str, rel: &str) -> Result<Option<String>, String> {
    let out = git_cmd(repo_root)
        .args(["show", &format!("{rev}:{rel}")])
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Ok(None);
    }
    String::from_utf8(out.stdout)
        .map(Some)
        .map_err(|_| format!("{rev}:{rel}: non-UTF8 Rust source"))
}

fn read_candidate_file(
    repo_root: &Path,
    candidate: &CandidateSource,
    rel: &str,
) -> Result<Option<String>, String> {
    match candidate {
        CandidateSource::Commit(sha) => read_git_file(repo_root, sha, rel),
        CandidateSource::Index => {
            let out = git_cmd(repo_root)
                .args(["show", &format!(":{rel}")])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Ok(None);
            }
            String::from_utf8(out.stdout)
                .map(Some)
                .map_err(|_| format!("index:{rel}: non-UTF8 Rust source"))
        }
        CandidateSource::Worktree => {
            let p = repo_root.join(rel);
            if !p.is_file() {
                return Ok(None);
            }
            fs::read_to_string(&p)
                .map(Some)
                .map_err(|e| format!("{rel}: {e}"))
        }
    }
}

fn analyze_symbols_and_tests(
    snapshot: &Path,
    bundle: &DiffBundle,
    s: &Settings,
    meta: Option<&WorkspaceMeta>,
    cli: &Config,
    report: &mut ReviewReport,
) -> Result<BTreeSet<String>, String> {
    let excluded: Vec<PathBuf> = s.exclude.iter().map(|p| snapshot.join(p)).collect();
    let sources = context_cmd::load_sources(snapshot, vec![snapshot.to_owned()], &excluded)?;
    let graph =
        context_cmd::graph_with_metadata(snapshot, &sources, s, &SealManifest::default(), meta);
    let candidate_test_modules = crate::domain::rules::cfg_test_child_files(&sources);
    let mut base_sources: BTreeMap<_, _> = sources.into_iter().collect();
    for (path, ch) in &bundle.rs_changes {
        if excluded
            .iter()
            .any(|dir| snapshot.join(path).starts_with(dir))
        {
            continue;
        }
        match &ch.old_src {
            Some(source) => {
                base_sources.insert(path.clone(), source.clone());
            }
            None => {
                base_sources.remove(path);
            }
        }
    }
    let base_sources: Vec<_> = base_sources.into_iter().collect();
    let base_test_modules = crate::domain::rules::cfg_test_child_files(&base_sources);
    let base_graph = ProjectGraph::build(&base_sources, &s.pure, &SealManifest::default());
    report.changed_symbols = changed_symbols(bundle, &base_graph, &graph);

    let mut block_policy = s.review_block_test_edits.clone();
    block_policy.extend(cli.block_test_edits.iter().cloned());

    for (path, ch) in &bundle.rs_changes {
        for notice in diff::audit_test_integrity(path, ch.old_src.as_deref(), ch.new_src.as_deref())
        {
            let kind_label = review::test_edit_kind_label(&notice.kind);
            let blocking = review::blocks_test_edit(&block_policy, kind_label);
            let snippet =
                diff_line_snippet(ch.old_src.as_deref(), ch.new_src.as_deref(), notice.line);
            if blocking {
                report.policy_violations.push(format!(
                    "blocked test edit ({kind_label}) in {}:{} `{}`",
                    notice.file, notice.line, notice.test
                ));
            }
            report.test_edits.push(TestEditRecord {
                file: notice.file,
                line: notice.line,
                test: notice.test,
                kind: kind_label.into(),
                blocking,
                snippet,
            });
        }
    }
    Ok(bundle
        .rs_changes
        .iter()
        .filter(|(path, ch)| {
            (ch.old_src.is_none() || base_test_modules.contains(*path))
                && (ch.new_src.is_none() || candidate_test_modules.contains(*path))
        })
        .map(|(path, _)| path.clone())
        .collect())
}

fn changed_symbols(
    bundle: &DiffBundle,
    base: &ProjectGraph,
    candidate: &ProjectGraph,
) -> Vec<ChangedSymbol> {
    let key = |n: &FnNode| (n.file.clone(), n.qualified_name.clone());
    let mut prior: BTreeMap<_, _> = base.nodes.iter().map(|n| (key(n), n)).collect();
    let mut changes = Vec::new();
    for node in &candidate.nodes {
        let Some(file) = bundle.rs_changes.get(&node.file) else {
            continue;
        };
        let old = prior.remove(&key(node));
        let touched = file.hunks.iter().any(|h| {
            overlaps(node, h.new_start, h.new_count)
                || old.is_some_and(|n| overlaps(n, h.old_start, h.old_count))
        });
        if touched {
            let kind = if old.is_some() {
                SymbolChange::Modified
            } else {
                SymbolChange::Added
            };
            let sig_changed = old.is_some_and(|n| n.signature != node.signature);
            changes.push(describe_symbol(candidate, node, kind, sig_changed));
        }
    }
    for node in prior.into_values() {
        if bundle.rs_changes.get(&node.file).is_some_and(|file| {
            file.hunks
                .iter()
                .any(|h| overlaps(node, h.old_start, h.old_count))
        }) {
            changes.push(describe_symbol(base, node, SymbolChange::Deleted, true));
        }
    }
    changes
}

fn overlaps(node: &FnNode, start: usize, count: usize) -> bool {
    count > 0 && start <= node.end_line && node.line < start.saturating_add(count)
}

fn describe_symbol(
    graph: &ProjectGraph,
    node: &FnNode,
    change_kind: SymbolChange,
    signature_changed: bool,
) -> ChangedSymbol {
    let callers = node
        .callers
        .iter()
        .take(5)
        .filter_map(|edge| {
            let caller = graph.nodes.get(edge.target)?;
            Some(format!(
                "{}:{} {}",
                caller.file, edge.line, caller.qualified_name
            ))
        })
        .collect();
    let unresolved = node
        .effects
        .surfaced_unresolved()
        .into_iter()
        .take(4)
        .map(|u| format!("{}:{} {} ({})", node.file, u.line, u.expr, u.reason))
        .collect();
    ChangedSymbol {
        file: node.file.clone(),
        line: node.line,
        qualified_name: node.qualified_name.clone(),
        signature: node.signature.clone(),
        change_kind,
        signature_changed,
        policy_status: node.policy_status.label().into(),
        effect_tag: node.effects.short_tag(),
        callers,
        unresolved,
    }
}

fn diff_line_snippet(old: Option<&str>, new: Option<&str>, line: usize) -> String {
    let idx = line.saturating_sub(1);
    let new_line = new.and_then(|s| s.lines().nth(idx)).map(str::trim);
    let old_line = old.and_then(|s| s.lines().nth(idx)).map(str::trim);
    match (old_line, new_line) {
        (Some(o), Some(n)) if o != n && !o.is_empty() && !n.is_empty() => {
            format!("- `{o}` / + `{n}`")
        }
        (_, Some(n)) if !n.is_empty() => format!("`{n}`"),
        (Some(o), _) if !o.is_empty() => format!("- `{o}`"),
        _ => "test body changed".into(),
    }
}

struct TestOverlay {
    tests: BTreeMap<String, Vec<String>>,
    grafted: BTreeMap<String, String>,
    test_files: Vec<String>,
    fixtures: Vec<String>,
}

impl TestOverlay {
    fn from_changes(bundle: DiffBundle, test_modules: &BTreeSet<String>) -> Self {
        let mut overlay = Self {
            tests: BTreeMap::new(),
            grafted: BTreeMap::new(),
            test_files: Vec::new(),
            fixtures: bundle.test_fixtures,
        };
        for (path, ch) in &bundle.rs_changes {
            let prior =
                mutate::prior_implementation(path, ch.old_src.as_deref(), ch.new_src.as_deref());
            if !prior.tests.is_empty() {
                overlay.tests.insert(path.clone(), prior.tests);
            }
            let is_test_crate = path.starts_with("tests/") || path.contains("/tests/");
            if is_test_crate || test_modules.contains(path) {
                overlay.test_files.push(path.clone());
            } else if prior.source != ch.old_src {
                if let Some(source) = prior.source {
                    overlay.grafted.insert(path.clone(), source);
                }
            }
        }
        overlay
    }
}

fn run_counterfactual_review(
    repo_root: &Path,
    temp: &Path,
    sub_rel: &Path,
    range: &ReviewRange,
    overlay: &TestOverlay,
    cli: &Config,
    report: &mut ReviewReport,
) -> Result<(), String> {
    if overlay.tests.is_empty() {
        return Ok(());
    }

    let cand_root = temp.join("candidate");
    let base_root = temp.join("base");
    fs::create_dir_all(&base_root).map_err(|e| e.to_string())?;

    if matches!(range.candidate, CandidateSource::Worktree) {
        copy_dir(repo_root, &cand_root).map_err(|e| format!("copy candidate: {e}"))?;
    }
    copy_tree(repo_root, &range.base_sha, &base_root)?;

    let (mut prod_files, mut base_test_lines) = apply_base_overlays(
        repo_root,
        &range.base_sha,
        &cand_root,
        &base_root,
        overlay,
        report,
    )?;
    add_sub_rel_aliases(sub_rel, &mut prod_files, &mut base_test_lines)?;

    let cand_cwd = cand_root.join(sub_rel);
    let base_cwd = base_root.join(sub_rel);
    let (cargo, meta_json) =
        Cargo::for_review_project(temp, &repo_root.join(sub_rel), &cand_cwd, cli)?;

    let mut cand_prod_files = collect_rs_paths(&cand_root)?;
    let mut cand_test_lines = collect_inline_test_lines(&cand_root, &cand_prod_files)?;
    add_sub_rel_aliases(sub_rel, &mut cand_prod_files, &mut cand_test_lines)?;

    let ctx = RunContext {
        cargo: &cargo,
        meta_json: meta_json.as_ref(),
        cand_root: &cand_root,
        cand_cwd: &cand_cwd,
        base_root: &base_root,
        base_cwd: &base_cwd,
        base_sha: &range.base_sha,
        cli,
        cand_prod_files: &cand_prod_files,
        cand_test_lines: &cand_test_lines,
        base_prod_files: &prod_files,
        base_test_lines: &base_test_lines,
    };
    review_runner::run_counterfactual_fast(&ctx, &overlay.tests, report)
}

fn add_sub_rel_aliases(
    sub_rel: &Path,
    prod_files: &mut BTreeSet<String>,
    test_lines: &mut TestLineMap,
) -> Result<(), String> {
    if sub_rel.as_os_str().is_empty() {
        return Ok(());
    }
    let prefix = format!("{}/", rel_slash(sub_rel)?);
    let crate_local: Vec<String> = prod_files
        .iter()
        .filter_map(|p| p.strip_prefix(&prefix).map(str::to_owned))
        .collect();
    prod_files.extend(crate_local);
    let local_lines: Vec<(String, Vec<std::ops::RangeInclusive<usize>>)> = test_lines
        .iter()
        .filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_owned(), v.clone())))
        .collect();
    for (k, v) in local_lines {
        test_lines.entry(k).or_insert(v);
    }
    Ok(())
}

fn apply_base_overlays(
    repo_root: &Path,
    base_sha: &str,
    cand_root: &Path,
    base_root: &Path,
    overlay: &TestOverlay,
    report: &mut ReviewReport,
) -> Result<(BTreeSet<String>, TestLineMap), String> {
    let base_tree_raw =
        checked(git_cmd(repo_root).args(["ls-tree", "-r", "--name-only", "-z", base_sha]))?;
    let mut prod_files = BTreeSet::new();
    for rel in base_tree_raw.split_terminator('\0') {
        if rel.ends_with(".rs") && !is_skipped_graph_path(Path::new(rel)) {
            prod_files.insert(rel.to_owned());
        }
    }

    for path in &overlay.test_files {
        copy_overlay_file(cand_root, base_root, path)?;
        report.overlaid_inputs.push(OverlayRecord {
            path: path.clone(),
            kind: "test-file".into(),
        });
    }
    for (path, src) in &overlay.grafted {
        let dst = base_root.join(path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&dst, src).map_err(|e| format!("{path}: {e}"))?;
        report.overlaid_inputs.push(OverlayRecord {
            path: path.clone(),
            kind: "grafted-inline-tests".into(),
        });
    }
    for path in &overlay.fixtures {
        copy_overlay_file(cand_root, base_root, path)?;
        report.overlaid_inputs.push(OverlayRecord {
            path: path.clone(),
            kind: "test-fixture".into(),
        });
    }

    for test_file in &overlay.test_files {
        prod_files.remove(test_file);
    }
    let base_test_lines = collect_inline_test_lines(base_root, &prod_files)?;
    Ok((prod_files, base_test_lines))
}

fn copy_overlay_file(cand_root: &Path, base_root: &Path, rel: &str) -> Result<(), String> {
    let src = cand_root.join(rel);
    let dst = base_root.join(rel);
    if src.is_file() {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(&src, &dst).map_err(|e| format!("overlay {rel}: {e}"))?;
    } else if dst.is_file() {
        fs::remove_file(&dst).map_err(|e| format!("remove overlaid {rel}: {e}"))?;
    }
    Ok(())
}

fn collect_rs_paths(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut files = BTreeSet::new();
    let mut visited = BTreeSet::new();
    collect_files(root, &[], None, &[], &mut files, &mut visited, false)?;
    let mut out = BTreeSet::new();
    for path in files {
        out.insert(rel_slash(path.strip_prefix(root).unwrap_or(&path))?);
    }
    Ok(out)
}

fn collect_inline_test_lines(
    root: &Path,
    prod_files: &BTreeSet<String>,
) -> Result<TestLineMap, String> {
    let mut sources = Vec::new();
    for rel in prod_files {
        let p = root.join(rel);
        if let Ok(src) = fs::read_to_string(p) {
            if src.contains("test") {
                sources.push((rel.clone(), src));
            }
        }
    }
    Ok(review::collect_test_line_map(&sources))
}

fn apply_review_policy(cli: &Config, report: &mut ReviewReport) {
    for cf in &report.counterfactual {
        if cf.kind == CounterfactualKind::CandidateFailed {
            report.policy_violations.push(format!(
                "candidate test `{}` failed: {}",
                cf.test_name, cf.detail
            ));
        }
    }
    if cli.flags.contains(&Flag::RequireRegression) {
        let has_confirmed = report
            .counterfactual
            .iter()
            .any(|c: &CounterfactualEvidence| c.kind.is_confirmed_regression());
        if !has_confirmed {
            report.policy_violations.push(format!(
                "--require-regression: no test confirmed a reproducible failure on base {}",
                report.short_base()
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_rel_aliases_preserve_inline_test_spans_for_nested_crates() {
        let mut prod_files = BTreeSet::from(["sub/src/lib.rs".to_owned()]);
        let mut test_lines = review::collect_test_line_map(&[(
            "sub/src/lib.rs".into(),
            "pub fn f() -> u8 { 1 }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { panic!(); }\n}\n".into(),
        )]);
        add_sub_rel_aliases(Path::new("sub"), &mut prod_files, &mut test_lines).unwrap();
        assert!(review::is_production_site(
            "src/lib.rs",
            1,
            &prod_files,
            &test_lines
        ));
        assert!(!review::is_production_site(
            "src/lib.rs",
            5,
            &prod_files,
            &test_lines
        ));
    }
}
