use crate::{
    domain::mutate::{self, CounterfactualResult, Mutant, MutationOutcome, TestRun},
    report::{Finding, Notice, Principle},
    verification::{clone_seed, install_prior, outcome, test},
    Config, Path, Report,
};
use std::fs;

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

fn exact_test(dir: &Path, seed: &Path, cli: &Config, name: &str) -> Result<TestRun, String> {
    let out = test(dir, seed, cli, &[name, "--", "--exact", "--format", "pretty"])?;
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
            Ok(TestRun::Inconclusive(crate::failure(&out)))
        }
    }
}

fn candidate_tests(dir: &Path, seed: &Path, cli: &Config, r: &Report) -> Result<Vec<String>, String> {
    let listed = test(dir, seed, cli, &["--", "--list"])?;
    if !listed.status.success() {
        return Err(crate::failure(&listed));
    }
    let names = exact_names(&String::from_utf8_lossy(&listed.stdout), &r.regression_tests)?;
    for name in &names {
        match exact_test(dir, seed, cli, name)? {
            TestRun::Passed => {}
            TestRun::Failed => return Err(format!("candidate test {name} failed")),
            TestRun::Inconclusive(reason) => return Err(format!("candidate test {name}: {reason}")),
        }
    }
    Ok(names)
}

fn baseline(dir: &Path, root: &Path, cli: &Config) -> Result<(), String> {
    let out = test(dir, root, cli, &[])?;
    if !out.status.success() {
        return Err(format!("baseline cargo test: {}", crate::failure(&out)));
    }
    Ok(())
}

type Comparisons = Vec<(String, CounterfactualResult)>;
type Results = Vec<(Mutant, MutationOutcome)>;

enum Job {
    FullSuite,
    CompareBase,
    Mutate(Mutant),
}

#[derive(Default)]
struct Evidence {
    comparisons: Comparisons,
    mutants: Results,
}

impl Job {
    fn observe(
        &self,
        dir: &Path,
        worker: &Path,
        cli: &Config,
        names: &[String],
        report: &Report,
        evidence: &mut Evidence,
    ) -> Result<(), String> {
        match self {
            Self::FullSuite => baseline(dir, worker, cli)?,
            Self::CompareBase => {
                install_prior(dir, report).map_err(|e| e.to_string())?;
                for name in names {
                    let base = exact_test(dir, worker, cli, name)?;
                    evidence
                        .comparisons
                        .push((name.clone(), mutate::counterfactual_result(base, TestRun::Passed)));
                }
            }
            Self::Mutate(mutant) => {
                let path = dir.join(&mutant.file);
                let src = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let edited = mutant.apply(&src);
                if edited == src {
                    return Err(format!("mutant source changed: {}", mutant.file));
                }
                fs::write(path, edited).map_err(|e| e.to_string())?;
                evidence
                    .mutants
                    .push((mutant.clone(), mutant_outcome(dir, worker, cli, names)?));
            }
        }
        Ok(())
    }
}

/// Every queued job starts from the same prebuilt candidate. The thread budget covers
/// the full-suite baseline and I₀ as well as mutants. Publish evidence only after all complete.
pub(super) fn evaluate(
    seed: &Path,
    relative: &Path,
    cli: &Config,
    mutants: Vec<Mutant>,
    r: &mut Report,
) -> Result<Results, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = seed.join(relative);
    let mut jobs = Vec::new();
    let names = if r.regression_tests.is_empty() {
        baseline(&dir, seed, cli)?;
        Vec::new()
    } else {
        let selected = candidate_tests(&dir, seed, cli, r)?;
        jobs.extend([Job::FullSuite, Job::CompareBase]);
        selected
    };
    jobs.extend(mutants.into_iter().map(Job::Mutate));
    let lanes = cli
        .jobs
        .map_or_else(
            || std::thread::available_parallelism().map_or(1, |n| n.get().min(4)),
            |n| usize::from(n.get()),
        )
        .min(jobs.len());
    let cursor = AtomicUsize::new(0);
    let run_lane = |lane| -> Result<Evidence, String> {
        let worker = seed.with_file_name(format!("worker-{lane}"));
        let dir = worker.join(relative);
        let mut evidence = Evidence::default();
        while let Some(job) = jobs.get(cursor.fetch_add(1, Ordering::Relaxed)) {
            clone_seed(seed, &worker)?;
            if let Err(reason) = job.observe(&dir, &worker, cli, &names, r, &mut evidence) {
                cursor.store(jobs.len(), Ordering::Relaxed);
                return Err(reason);
            }
            fs::remove_dir_all(&worker).map_err(|e| e.to_string())?;
        }
        Ok(evidence)
    };
    let mut observed = std::thread::scope(|scope| -> Result<Evidence, String> {
        let mut handles = Vec::new();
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
        }
        Ok(all)
    })?;
    for (name, regression) in observed.comparisons {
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
    observed.mutants.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    Ok(observed.mutants)
}

fn mutant_outcome(
    dir: &Path,
    worker: &Path,
    cli: &Config,
    focused: &[String],
) -> Result<MutationOutcome, String> {
    if let Some(name) = focused.first() {
        if exact_test(dir, worker, cli, name)? == TestRun::Failed {
            return Ok(MutationOutcome::Killed);
        }
    }
    outcome(&test(dir, worker, cli, &[])?)
}
