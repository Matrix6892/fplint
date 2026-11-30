use crate::{
    domain::telemetry::{self, FindingFingerprint, Mode, TelemetryEvent},
    report, Action, Config, Report, Verdict,
};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub fn stats(path: &str) -> Result<String, String> {
    let src = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let events = telemetry::read_jsonl(&src)?;
    Ok(telemetry::render_scorecard(&telemetry::analyze_telemetry(
        &events,
    )))
}

pub fn append(path: &str, cli: &Config, report: &Report, elapsed: Duration) -> Result<(), String> {
    let io_error = |e: std::io::Error| format!("{path}: {e}");
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .map_err(io_error)?;
    file.lock().map_err(io_error)?;
    let mut log = String::new();
    file.read_to_string(&mut log).map_err(io_error)?;
    let seq = telemetry::read_jsonl(&log)?
        .iter()
        .map(|e| e.seq)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("telemetry sequence overflow")?;
    let c = &report.coverage;
    let status = report::verdict(report);
    let mode = if cli.action == Action::Verify {
        Mode::Verify
    } else if cli.run_clippy {
        Mode::Full
    } else {
        Mode::Fast
    };
    let cargo = report
        .verify_cargo
        .as_deref()
        .unwrap_or(if c.clippy_ran && c.clippy_exit_ok {
            "ok"
        } else if c.clippy_ran {
            "failed"
        } else {
            "not_run"
        });
    let event = TelemetryEvent {
        schema: telemetry::SCHEMA.into(),
        timestamp_epoch_s: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs(),
        task_id: std::env::current_dir()
            .map_err(io_error)?
            .display()
            .to_string(),
        run_id: format!("{}-{seq}", std::process::id()),
        seq,
        mode,
        duration_ms: u64::try_from(elapsed.as_millis()).map_err(|e| e.to_string())?,
        files_scanned: c.files_scanned,
        cargo_status: cargo.into(),
        complete: status != Verdict::ToolFailure,
        verdict: match status {
            Verdict::Clean => "clean",
            Verdict::Violations => "violations",
            Verdict::ToolFailure => "tool_failure",
        }
        .into(),
        raw_clippy_bytes: c.raw_clippy_bytes,
        output_bytes: c.rendered_bytes,
        est_tokens: c.rendered_bytes.div_ceil(4),
        compression_ratio: telemetry::percent(c.raw_clippy_bytes, c.rendered_bytes) / 100.0,
        findings: report
            .findings
            .iter()
            .map(|f| FindingFingerprint {
                stable_id: f.stable_id.clone(),
                rule: f.rule.clone(),
                file: f.file.clone(),
                line: f.line,
            })
            .collect(),
        changed_lines_per_file: report.changed_lines.clone().into_iter().collect(),
        scope: format!("{:?} {} {:?}", cli.scope, c.scope_desc, cli.cargo_args),
        suppressed_rules: report.suppressed_rules.clone(),
        suppressed_ids: Vec::new(),
    };
    let line = telemetry::write_jsonl(&[event])?;
    if !log.is_empty() && !log.ends_with('\n') {
        file.write_all(b"\n").map_err(io_error)?;
    }
    file.write_all(line.as_bytes()).map_err(io_error)
}
