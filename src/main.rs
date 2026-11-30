//! Оболочка: читает файлы, запускает `cargo clippy` и `git diff`, печатает отчёт.
//! Все решения принимает чистый код в `domain`.

mod domain;

use domain::args::{self, Command, Config};
use domain::lints::{self, Classified};
use domain::report::{self, Report, Verdict};
use domain::rules::{self, Options};
use domain::diff;
use std::path::Path;
use std::process::ExitCode;

const SKIPPED_DIRS: &[&str] = &["target", "tests", "benches", "examples"];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args::parse(&args) {
        Ok(Command::Help) => {
            println!("{}", args::HELP);
            ExitCode::SUCCESS
        }
        Ok(Command::Run(config)) => run(&config),
        Err(problem) => {
            eprintln!("fplint: {problem}");
            ExitCode::from(2)
        }
    }
}

fn run(config: &Config) -> ExitCode {
    let options = Options { pure_names: config.pure_names.clone(), chain_limit: config.chain_limit };
    let mut report = Report::default();

    for file in rust_files(&config.paths) {
        match std::fs::read_to_string(&file) {
            Ok(src) => report.findings.extend(rules::check(&file, &src, &options)),
            Err(problem) => report.tool_problems.push(format!("не удалось прочитать {file}: {problem}")),
        }
    }
    if config.run_clippy {
        match clippy_output(&config.cargo_args) {
            Ok(output) => add_diagnostics(&mut report, &output),
            Err(problem) => report.tool_problems.push(problem),
        }
    }
    if let Some(changes) = git_diff(&config.base) {
        report.notices = diff::changed_checks(&changes);
    }

    // Одна и та же диагностика приходит от нескольких целей сборки (lib, bin).
    report.errors.dedup();
    report.findings.sort();
    report.findings.dedup();
    report.warnings.sort();
    report.warnings.dedup();

    print!("{}", report::render(&report));
    match report::verdict(&report) {
        Verdict::Clean => ExitCode::SUCCESS,
        Verdict::Violations => ExitCode::from(1),
        Verdict::ToolFailure => ExitCode::from(2),
    }
}

fn add_diagnostics(report: &mut Report, cargo_stdout: &str) {
    for diagnostic in cargo_stdout.lines().filter_map(lints::parse_cargo_line) {
        match lints::classify(diagnostic) {
            Some(Classified::Error(error)) => report.errors.push(error),
            Some(Classified::Finding(finding)) => report.findings.push(finding),
            Some(Classified::Warning(warning)) => report.warnings.push(warning),
            None => {}
        }
    }
}

/// Все `.rs` под заданными путями, кроме сборочных и тестовых каталогов.
fn rust_files(roots: &[String]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    let mut pending: Vec<String> = roots.to_vec();
    while let Some(path) = pending.pop() {
        if Path::new(&path).is_file() {
            if path.ends_with(".rs") {
                files.push(path.strip_prefix("./").unwrap_or(&path).to_string());
            }
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_skipped = name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_str());
            if !is_skipped {
                pending.push(format!("{}/{name}", path.trim_end_matches('/')));
            }
        }
    }
    files.sort();
    files
}

/// Вывод `cargo clippy` в JSON. Ошибка — только если clippy не запустился или упал без диагностик.
fn clippy_output(cargo_args: &[String]) -> Result<String, String> {
    let output = std::process::Command::new("cargo")
        .arg("clippy")
        .arg("--message-format=json")
        .args(cargo_args)
        .arg("--")
        .args(lints::clippy_flags())
        .output()
        .map_err(|problem| format!("не удалось запустить cargo clippy: {problem}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let has_diagnostics = stdout.lines().any(|line| lints::parse_cargo_line(line).is_some());
    if output.status.success() || has_diagnostics {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        Err(format!("cargo clippy завершился с ошибкой: {}", tail.join(" | ")))
    }
}

/// Изменения относительно `base`; `None`, если это не git-репозиторий или ссылки нет.
fn git_diff(base: &str) -> Option<String> {
    let output = std::process::Command::new("git").args(["diff", "-U0", base, "--", "."]).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}
