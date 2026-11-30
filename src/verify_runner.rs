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

pub(super) fn counterfactual(
    dir: &Path,
    seed: &Path,
    cli: &Config,
    r: &mut Report,
) -> Result<Vec<String>, String> {
    if r.regression_tests.is_empty() {
        return Ok(Vec::new());
    }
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
    let base = seed.with_file_name("base");
    clone_seed(seed, &base)?;
    let prior = base.join(dir.strip_prefix(seed).map_err(|e| e.to_string())?);
    install_prior(&prior, r).map_err(|e| e.to_string())?;
    for name in &names {
        let regression =
            mutate::counterfactual_result(exact_test(&prior, &base, cli, name)?, TestRun::Passed);
        if regression == CounterfactualResult::FailedToFailOnBase
            && cli.flags.contains(&crate::Flag::Counterfactual)
        {
            r.findings.push(Finding::source("counterfactual", 1, Principle::P1, "failed-to-fail-on-base",
                format!("FailedToFailOnBase: test {name} still passes on base {} → test does not reproduce the bug!", cli.base), &[]));
        }
        r.notices.push(Notice {
            file: "counterfactual".into(),
            message: format!("test {name}: {regression:?}"),
        });
    }
    Ok(names)
}

type Results = Vec<(Mutant, MutationOutcome)>;

pub(super) fn parallel_mutations(
    seed: &Path,
    relative: &Path,
    cli: &Config,
    mutants: &[Mutant],
    focused: &[String],
) -> Result<Results, String> {
    if mutants.is_empty() {
        return Ok(Vec::new());
    }
    let jobs = cli
        .jobs
        .map_or_else(
            || std::thread::available_parallelism().map_or(1, |n| n.get().min(4)),
            |n| usize::from(n.get()),
        )
        .min(mutants.len());
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for lane in 0..jobs {
            let worker_thread = std::thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let worker = seed.with_file_name(format!("worker-{lane}"));
                    let mut results = Vec::new();
                    for mutant in mutants.iter().skip(lane).step_by(jobs) {
                        clone_seed(seed, &worker)?;
                        let dir = worker.join(relative);
                        let path = dir.join(&mutant.file);
                        let src = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                        let edited = mutant.apply(&src);
                        if edited == src {
                            return Err(format!("mutant source changed: {}", mutant.file));
                        }
                        fs::write(path, edited).map_err(|e| e.to_string())?;
                        results.push((mutant.clone(), mutant_outcome(&dir, &worker, cli, focused)?));
                        fs::remove_dir_all(&worker).map_err(|e| e.to_string())?;
                    }
                    Ok(results)
                })
                .map_err(|e| format!("start mutation worker: {e}"))?;
            handles.push(worker_thread);
        }
        let mut results = Vec::new();
        for handle in handles {
            let batch: Result<Results, String> = handle.join().map_err(|_| "mutation worker failed")?;
            results.extend(batch?);
        }
        results.sort_by(|a, b| a.0.id.cmp(&b.0.id));
        Ok(results)
    })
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
