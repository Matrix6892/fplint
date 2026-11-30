//! Direct libtest Mutant Schemata eligibility and staged test binary execution.

use crate::{
    domain::{json, lexer::Comment, mutate::MutationOutcome},
    verification::Cargo,
    verify_io::{run_with_timeout, COMMAND_TIMEOUT},
    Path, PathBuf, Process,
};
use std::{fs, time::Instant};

/// Detect whether any doc comment contains an executable Rust doctest code fence.
/// Plain `///` prose comments do NOT run as doctests and must not disable Mutant Schemata.
fn has_executable_doctest(comments: &[Comment<'_>]) -> bool {
    let mut in_fence = false;
    for comment in comments.iter().filter(|c| c.is_doc) {
        let body = comment
            .text
            .trim_start_matches('/')
            .trim_start_matches('!')
            .trim_start_matches('*');
        for raw_line in body.lines() {
            let line = raw_line.trim().trim_start_matches('*').trim();
            if let Some(tag) = line.strip_prefix("```") {
                if in_fence {
                    in_fence = false;
                } else {
                    in_fence = true;
                    let tokens: Vec<_> = tag
                        .split(|c: char| c == ',' || c.is_whitespace())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let non_exec = tokens.iter().any(|t| {
                        matches!(
                            t.to_ascii_lowercase().as_str(),
                            "ignore"
                                | "text"
                                | "no_run"
                                | "compile_fail"
                                | "json"
                                | "toml"
                                | "sh"
                                | "bash"
                                | "shell"
                                | "powershell"
                                | "mermaid"
                                | "cpp"
                                | "c"
                                | "yaml"
                                | "md"
                        )
                    });
                    if !non_exec {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Direct libtest execution needs neither executable rustdoc doctests nor custom Cargo runners.
pub(crate) fn direct_sources(dir: &Path) -> Result<bool, String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            if !direct_sources(&path)? {
                return Ok(false);
            }
            continue;
        }
        if path.file_name().is_some_and(|name| name == "Cargo.toml")
            && fs::read_to_string(&path)
                .map_err(|e| e.to_string())?
                .contains("harness")
        {
            return Ok(false);
        }
        if path.extension().is_some_and(|ext| ext == "rs") {
            let src = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let lexed = crate::domain::lexer::lex_full(&src);
            let source_macro = lexed.tokens.windows(2).any(|pair| {
                matches!(
                    pair[0].ident(),
                    Some("include" | "include_str" | "include_bytes" | "file" | "line" | "column")
                ) && pair[1].is_punct('!')
            });
            let doc_attr = lexed
                .tokens
                .windows(3)
                .any(|t| t[0].is_punct('#') && t[1].is_punct('[') && t[2].is_ident("doc"));
            if source_macro
                || has_executable_doctest(&lexed.comments)
                || doc_attr
                || src.contains("CARGO_MANIFEST_DIR")
                || src.contains("FPLINT_MUTANT")
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(crate) struct TestBinaries(Vec<(PathBuf, PathBuf)>);

impl TestBinaries {
    pub fn parse_and_stage(
        root: &Path,
        target: &Path,
        output: &[u8],
    ) -> Result<Option<Self>, String> {
        let canon_root = crate::canonical(root)?;
        let canon_target = crate::canonical(target)?;
        let mut raw_bins = Vec::new();
        for line in std::str::from_utf8(output)
            .map_err(|e| e.to_string())?
            .lines()
        {
            let Ok(record) = json::parse(line) else {
                continue;
            };
            if record.get("reason").and_then(json::Json::text) != Some("compiler-artifact")
                || !record
                    .get("profile")
                    .and_then(|p| p.get("test"))
                    .is_some_and(json::Json::is_true)
            {
                continue;
            }
            let Some(exec_str) = record.get("executable").and_then(json::Json::text) else {
                continue;
            };
            let binary = crate::canonical(Path::new(exec_str))?;
            if binary.strip_prefix(&canon_target).is_err() {
                continue;
            }
            let Some(manifest_str) = record.get("manifest_path").and_then(json::Json::text) else {
                continue;
            };
            let manifest = crate::canonical(Path::new(manifest_str))?;
            let Some(rel_dir) = manifest
                .parent()
                .and_then(|p| p.strip_prefix(&canon_root).ok())
            else {
                continue;
            };
            raw_bins.push((rel_dir.to_owned(), binary));
        }
        raw_bins.sort();
        raw_bins.dedup();
        Ok((!raw_bins.is_empty()).then_some(Self(raw_bins)))
    }

    pub fn run(
        &self,
        cargo: &Cargo,
        root: &Path,
        id: usize,
    ) -> Result<Option<MutationOutcome>, String> {
        let started = Instant::now();
        let target = cargo.target_dir_for(root);
        for (relative, binary) in &self.0 {
            let remaining = COMMAND_TIMEOUT.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Ok(Some(MutationOutcome::TimedOut));
            }
            let mut cmd = Process::new(binary);
            cmd.arg("--quiet")
                .env("CARGO_HOME", &cargo.home)
                .env("CARGO_TARGET_DIR", &target)
                .env("CARGO_BUILD_BUILD_DIR", &target)
                .env("CARGO_TERM_COLOR", "never")
                .env("FPLINT_MUTANT", id.to_string())
                .current_dir(root.join(relative));
            let out = run_with_timeout(cmd, remaining)?;
            if out.timed_out {
                return Ok(Some(MutationOutcome::TimedOut));
            }
            match out.code() {
                Some(0) => {}
                Some(101)
                    if String::from_utf8_lossy(&out.stdout).contains("test result: FAILED.") =>
                {
                    return Ok(Some(MutationOutcome::Killed));
                }
                _ => return Ok(None),
            }
        }
        Ok(Some(MutationOutcome::Survived))
    }
}
