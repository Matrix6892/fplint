use crate::{
    domain::mutate::{self, CounterfactualResult, Mutant, MutationOutcome, SchemaEdit, TestRun},
    report::{Finding, Notice, Principle},
    verification::{clone_seed, install_prior, outcome, Cargo, TestBinaries},
    Config, Path, Report,
};
use std::{collections::BTreeMap, fs};

/// Resolve inline module paths against the names libtest actually registered.
fn exact_names(list: &str, changed: &[String]) -> Result<Vec<String>, String> {
    let names: Vec<_> = list.lines().filter_map(|l| l.strip_suffix(": test")).collect();
    let mut selected = std::collections::BTreeSet::new();
    for name in changed {
        let suffix = format!("::{name}");
        let mut matches = names
            .iter()
            .filter(|actual| **actual == name || actual.ends_with(&suffix));
        let actual = matches
            .next()
            .ok_or_else(|| format!("changed test {name} was not registered"))?;
        if matches.next().is_some() || !selected.insert((*actual).to_owned()) {
            return Err(format!("ambiguous changed test {name}"));
        }
    }
    Ok(selected.into_iter().collect())
}

fn exact_test(cargo: &Cargo, dir: &Path, seed: &Path, cli: &Config, name: &str) -> Result<TestRun, String> {
    let out = cargo.test(dir, seed, cli, &[name, "--", "--exact", "--format", "pretty"])?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let ran = |state| {
        let record = format!("test {name} ... {state}");
        let panic_record = format!("test {name} - should panic ... {state}");
        stdout
            .lines()
            .filter(|line| *line == record || *line == panic_record)
            .count()
            == 1
    };
    match outcome(&out) {
        Ok(MutationOutcome::Survived) if ran("ok") => Ok(TestRun::Passed),
        Ok(MutationOutcome::Killed) if ran("FAILED") => Ok(TestRun::Failed),
        Ok(MutationOutcome::Survived) => {
            Ok(TestRun::Inconclusive(format!("{name} did not run exactly once")))
        }
        Ok(MutationOutcome::TimedOut) => Err(format!("test {name} timed out")),
        Err(reason) => Err(reason),
        Ok(MutationOutcome::Killed | MutationOutcome::Uncompilable) => {
            Ok(TestRun::Inconclusive(out.failure_summary()))
        }
    }
}

fn candidate_tests(
    cargo: &Cargo,
    dir: &Path,
    seed: &Path,
    cli: &Config,
    r: &Report,
) -> Result<Vec<String>, String> {
    let listed = cargo.test(dir, seed, cli, &["--", "--list"])?;
    if !listed.success() {
        return Err(listed.failure_summary());
    }
    let names = exact_names(&String::from_utf8_lossy(&listed.stdout), &r.regression_tests)?;
    for name in &names {
        match exact_test(cargo, dir, seed, cli, name)? {
            TestRun::Passed => {}
            TestRun::Failed => return Err(format!("candidate test {name} failed")),
            TestRun::Inconclusive(reason) => return Err(format!("candidate test {name}: {reason}")),
        }
    }
    Ok(names)
}

fn baseline(cargo: &Cargo, dir: &Path, root: &Path, cli: &Config) -> Result<(), String> {
    let out = cargo.test(dir, root, cli, &[])?;
    if !out.success() {
        return Err(format!("baseline cargo test: {}", out.failure_summary()));
    }
    Ok(())
}

type Comparisons = Vec<(String, CounterfactualResult)>;
type Results = Vec<(Mutant, MutationOutcome)>;

enum Job {
    FullSuite,
    CompareBase,
    CheckCandidate,
    Mutate { index: usize, schema: Option<usize> },
}

#[derive(Default)]
struct Evidence {
    comparisons: Comparisons,
    mutants: Results,
    direct: usize,
}

fn collect_evidence(
    lanes: usize,
    run_lane: impl Fn(usize) -> Result<Evidence, String> + Sync,
) -> Result<Evidence, String> {
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        let run_lane = &run_lane;
        for lane in 0..lanes {
            handles.push(
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || run_lane(lane))
                    .map_err(|e| format!("start verification worker: {e}"))?,
            );
        }
        let mut all = Evidence::default();
        for handle in handles {
            let batch = handle.join().map_err(|_| "verification worker failed")??;
            all.comparisons.extend(batch.comparisons);
            all.mutants.extend(batch.mutants);
            all.direct += batch.direct;
        }
        Ok(all)
    })
}

struct SchemaPlan {
    batches: Vec<TestBinaries>,
    membership: BTreeMap<usize, usize>,
}

impl SchemaPlan {
    fn compile(
        seed: &Path,
        relative: &Path,
        cargo: &Cargo,
        cli: &Config,
        mutants: &[Mutant],
    ) -> Result<Self, String> {
        let mut plan = Self {
            batches: Vec::new(),
            membership: BTreeMap::new(),
        };
        if !cargo.direct {
            return Ok(plan);
        }
        let candidate = seed.join(relative);
        let mut by_file = BTreeMap::<&str, Vec<_>>::new();
        for (index, mutant) in mutants.iter().enumerate() {
            by_file.entry(&mutant.file).or_default().push((index + 1, mutant));
        }
        let mut batches = Vec::<BTreeMap<&str, Vec<SchemaEdit>>>::new();
        for (file, group) in by_file {
            let source = fs::read_to_string(candidate.join(file)).map_err(|e| e.to_string())?;
            for edit in mutate::schema_edits(&source, group) {
                let free = batches.iter().position(|batch| {
                    batch.get(file).is_none_or(|edits| {
                        edits.iter().all(|other| {
                            edit.span.end <= other.span.start || other.span.end <= edit.span.start
                        })
                    })
                });
                let index = free.unwrap_or(batches.len());
                if free.is_none() {
                    batches.push(BTreeMap::new());
                }
                batches[index].entry(file).or_default().push(edit);
            }
        }
        for (index, batch) in batches.into_iter().enumerate() {
            let root = seed.with_file_name(format!("schema-{index}"));
            clone_seed(seed, &root)?;
            let mut ids = Vec::new();
            for (file, edits) in batch {
                let path = root.join(relative).join(file);
                let source = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                ids.extend(edits.iter().map(|edit| edit.id));
                fs::write(path, mutate::instrument(&source, edits)).map_err(|e| e.to_string())?;
            }
            let Some(binaries) = cargo.compile(&root, relative, cli)? else {
                continue;
            };
            // Compare the inactive schema to the passing candidate before trusting it.
            let check = seed.with_file_name("schema-check");
            clone_seed(seed, &check)?;
            let inactive = binaries.run(cargo, &check, 0)?;
            fs::remove_dir_all(&check).map_err(|e| e.to_string())?;
            if inactive == Some(MutationOutcome::Survived) {
                plan.membership
                    .extend(ids.into_iter().map(|id| (id, plan.batches.len())));
                plan.batches.push(binaries);
            }
        }
        Ok(plan)
    }
}

/// Publish evidence only after the baseline, comparisons and every mutant complete.
pub(super) fn evaluate(
    seed: &Path,
    relative: &Path,
    cargo: &Cargo,
    cli: &Config,
    mutants: Vec<Mutant>,
    r: &mut Report,
) -> Result<Results, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut jobs = Vec::new();
    let names = if r.regression_tests.is_empty() {
        Vec::new()
    } else {
        let control = seed.with_file_name("control");
        clone_seed(seed, &control)?;
        let dir = control.join(relative);
        let selected = candidate_tests(cargo, &dir, &control, cli, r)?;
        jobs.extend([Job::FullSuite, Job::CompareBase]);
        selected
    };
    let plan = SchemaPlan::compile(seed, relative, cargo, cli, &mutants)?;
    if names.is_empty() {
        if plan.batches.is_empty() {
            let control = seed.with_file_name("control");
            clone_seed(seed, &control)?;
            baseline(cargo, &control.join(relative), &control, cli)?;
        } else {
            // The inactive schema already ran the suite; run `cargo check --tests` in parallel with schema executions.
            jobs.push(Job::CheckCandidate);
        }
    }
    jobs.extend(mutants.iter().enumerate().map(|(index, _)| Job::Mutate {
        index,
        schema: plan.membership.get(&(index + 1)).copied(),
    }));
    let lanes = cli
        .jobs
        .map_or_else(
            || std::thread::available_parallelism().map_or(1, |n| n.get().min(4)),
            |n| usize::from(n.get()),
        )
        .min(jobs.len());
    let cursor = AtomicUsize::new(0);
    let observe = |lane| -> Result<Evidence, String> {
        let worker = seed.with_file_name(format!("worker-{lane}"));
        let dir = worker.join(relative);
        let mut evidence = Evidence::default();
        while let Some(job) = jobs.get(cursor.fetch_add(1, Ordering::Relaxed)) {
            clone_seed(seed, &worker)?;
            match *job {
                Job::FullSuite => baseline(cargo, &dir, &worker, cli)?,
                Job::CheckCandidate => cargo.check_candidate(&dir, &worker, cli)?,
                Job::CompareBase => {
                    install_prior(&dir, r).map_err(|e| e.to_string())?;
                    for name in &names {
                        let base = exact_test(cargo, &dir, &worker, cli, name)?;
                        evidence
                            .comparisons
                            .push((name.clone(), mutate::counterfactual_result(base, TestRun::Passed)));
                    }
                }
                Job::Mutate { index, schema } => {
                    let mutant = &mutants[index];
                    let direct = match schema {
                        Some(batch) => plan.batches[batch].run(cargo, &worker, index + 1)?,
                        None => None,
                    };
                    let observed = if let Some(observed) = direct {
                        evidence.direct += 1;
                        observed
                    } else {
                        if schema.is_some() {
                            // An unrecognized test exit may have left files in the worker.
                            fs::remove_dir_all(&worker).map_err(|e| e.to_string())?;
                            clone_seed(seed, &worker)?;
                        }
                        install_mutant(&dir, mutant)?;
                        outcome(&cargo.test(&dir, &worker, cli, &[])?)?
                    };
                    evidence.mutants.push((mutant.clone(), observed));
                }
            }
            fs::remove_dir_all(&worker).map_err(|e| e.to_string())?;
        }
        Ok(evidence)
    };
    let run_lane = |lane| {
        let evidence = observe(lane);
        if evidence.is_err() {
            cursor.store(jobs.len(), Ordering::Relaxed);
        }
        evidence
    };
    let mut observed = collect_evidence(lanes, run_lane)?;
    if !mutants.is_empty() {
        r.notices.push(Notice {
            file: "verify".into(),
            message: format!(
                "{} schema executions in {} batches, {} individual compilations",
                observed.direct,
                plan.batches.len(),
                mutants.len() - observed.direct
            ),
        });
    }
    publish_comparisons(cli, r, observed.comparisons);
    observed.mutants.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    Ok(observed.mutants)
}

fn publish_comparisons(cli: &Config, r: &mut Report, comparisons: Comparisons) {
    for (name, regression) in comparisons {
        if regression == CounterfactualResult::FailedToFailOnBase
            && cli.flags.contains(&crate::Flag::Counterfactual)
        {
            let mut finding = Finding::source("counterfactual", 1, Principle::P1, "failed-to-fail-on-base",
                format!("FailedToFailOnBase: test {name} still passes on base {} → test does not reproduce the bug!", cli.base), &[]);
            finding.stable_id = crate::report::stable_id(&finding.rule, &finding.file, &name);
            r.findings.push(finding);
        }
        r.notices.push(Notice {
            file: "counterfactual".into(),
            message: format!("test {name}: {regression:?}"),
        });
    }
}

fn install_mutant(dir: &Path, mutant: &Mutant) -> Result<(), String> {
    let path = dir.join(&mutant.file);
    let source = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let edited = mutant.apply(&source);
    if edited == source {
        return Err(format!("mutant source changed: {}", mutant.file));
    }
    fs::write(path, edited).map_err(|e| e.to_string())
}
