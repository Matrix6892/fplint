use super::*;
pub(super) fn git_changes(
    cli: &Config,
    roots: &[PathBuf],
    dirs: &[PathBuf],
    meta: Option<&WorkspaceMeta>,
    excluded: &[PathBuf],
    r: &mut Report,
) -> Result<Option<BTreeSet<PathBuf>>, String> {
    let Some((base, patch)) = patch(cli)? else {
        return Ok(None);
    };
    let git = |opts: &[&str]| checked(Process::new("git").args(cli.diff_args(opts, &base)));
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let in_scope = |name: &str| {
        let path = cwd.join(name);
        name.ends_with(".rs")
            && roots.iter().any(|p| path.starts_with(p))
            && meta.is_none_or(|m| m.in_scope(&path, dirs))
            && (!excluded.iter().any(|p| path.starts_with(p)) || roots.contains(&path))
    };
    for change in diff::parse_unified_diff(&patch) {
        let Some(name) = change
            .new_path
            .as_ref()
            .or(change.old_path.as_ref())
            .filter(|p| in_scope(p))
        else {
            continue;
        };
        let old = change
            .old_path
            .as_ref()
            .map(|p| checked(Process::new("git").arg("show").arg(format!("{base}:./{p}"))))
            .transpose()?;
        let new = change
            .new_path
            .as_ref()
            .map(|p| {
                if cli.scope == Scope::Staged {
                    checked(Process::new("git").arg("show").arg(format!(":./{p}")))
                } else {
                    fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))
                }
            })
            .transpose()?;
        for n in diff::audit_test_integrity(name, old.as_deref(), new.as_deref()) {
            r.notices.push(report::Notice {
                file: format!("{}:{}", n.file, n.line),
                message: format!("test {}: {:?}", n.test, n.kind),
            });
        }
        let lines = change
            .hunks
            .iter()
            .flat_map(|h| h.new_start..h.new_start.saturating_add(h.new_count))
            .collect();
        if cli.action == Action::Verify {
            let variation =
                domain::mutate::prior_implementation(name, old.as_deref(), new.as_deref(), &change.hunks);
            r.regression_tests_changed |= variation.tests_changed;
            r.prior_sources.insert(name.clone(), variation.source);
        }
        r.changed_lines.insert(name.clone(), lines);
    }
    r.coverage.git_diff_ok = true;
    if cli.scope == Scope::All && cli.action != Action::Verify {
        return Ok(None);
    }
    let mut names = git(&["--relative", "--name-only", "--diff-filter=ACMRT", "-z"])?;
    if cli.scope == Scope::Changed || (cli.action == Action::Verify && cli.scope != Scope::Staged) {
        let others = checked(
            Process::new("git")
                .args(["ls-files", "--others", "--exclude-standard", "-z", "--"])
                .args(&cli.paths),
        )?;
        if cli.action == Action::Verify {
            for file in others.split_terminator('\0').filter(|p| in_scope(p)) {
                let src = fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
                let count = src.lines().count();
                let h = diff::HunkRange {
                    old_start: 0,
                    old_count: 0,
                    new_start: 1,
                    new_count: count,
                };
                let prior = domain::mutate::prior_implementation(file, None, Some(&src), &[h]);
                r.regression_tests_changed |= prior.tests_changed;
                r.prior_sources.insert(file.into(), prior.source);
                r.changed_lines.insert(file.into(), (1..=count).collect());
                for n in diff::audit_test_integrity(file, None, Some(&src)) {
                    r.notices.push(report::Notice {
                        file: format!("{}:{}", n.file, n.line),
                        message: format!("test {}: {:?}", n.test, n.kind),
                    });
                }
            }
        }
        names.push_str(&others);
    }
    let paths = names
        .split_terminator('\0')
        .map(|s| canonical(Path::new(s)))
        .collect::<Result<_, _>>()?;
    if cli.action == Action::Verify && cli.flags.contains(&Flag::ExplicitPaths) {
        Ok(None)
    } else {
        Ok(Some(paths))
    }
}

fn patch(cli: &Config) -> Result<Option<(String, String)>, String> {
    let opts = [
        "--relative",
        "--no-ext-diff",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-U0",
    ];
    let mut base = cli.base.clone();
    let invoke = |base: &str| {
        Process::new("git")
            .args(cli.diff_args(&opts, base))
            .env("LC_ALL", "C")
            .output()
            .map_err(|e| e.to_string())
    };
    let mut output = invoke(&base)?;
    if !output.status.success() {
        let probe = Process::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .env("LC_ALL", "C")
            .output()
            .map_err(|e| e.to_string())?;
        if !probe.status.success()
            && String::from_utf8_lossy(&probe.stderr).contains("not a git repository")
            && cli.scope == Scope::All
            && base == "HEAD"
            && (cli.action != Action::Verify || cli.flags.contains(&Flag::ExplicitPaths))
        {
            return Ok(None);
        }
        if base != "HEAD" || !probe.status.success() {
            return Err(failure(&output));
        }
        let head = Process::new("git")
            .args(["rev-parse", "--verify", "--quiet", "HEAD"])
            .status()
            .map_err(|e| e.to_string())?;
        if head.code() != Some(1) {
            return Err(failure(&output));
        }
        base = checked(Process::new("git").args(["hash-object", "-t", "tree", "--stdin"]))?
            .trim()
            .to_owned();
        output = invoke(&base)?;
        if !output.status.success() {
            return Err(failure(&output));
        }
    }
    let patch = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    Ok(Some((base, patch)))
}
