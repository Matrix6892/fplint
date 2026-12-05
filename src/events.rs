use crate::{
    domain::telemetry::{self, FindingFingerprint, Mode, TelemetryEvent},
    report, Action, Config, Report, Verdict,
};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

struct SnapshotStore(std::path::PathBuf);
impl SnapshotStore {
    fn new(log: &str, task: &str) -> Result<Self, String> {
        let path = fs::canonicalize(log).map_err(|e| e.to_string())?;
        let id = crate::domain::seal::sig_hash(&format!(
            "{}\0{task}",
            path.to_str().ok_or("non-UTF8 telemetry path")?
        ));
        let dir = path.with_file_name(format!(".fplint-snap-{id}"));
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(Self(dir))
    }
    fn read(&self, seq: u64) -> Result<Vec<(String, String)>, String> {
        use crate::domain::json::{parse, Json};
        let Some(text) = crate::optional_text(&self.0.join(seq.to_string()))? else {
            return Ok(Vec::new());
        };
        let Json::Arr(rows) = parse(&text).map_err(|e| format!("snapshot JSON at {}", e.at))?
        else {
            return Err("invalid snapshot".into());
        };
        rows.into_iter()
            .map(|row| {
                let Json::Arr(mut columns) = row else {
                    return Err("invalid snapshot row".into());
                };
                match (columns.pop(), columns.pop()) {
                    (Some(Json::Str(src)), Some(Json::Str(file))) if columns.is_empty() => {
                        Ok((file, src))
                    }
                    _ => Err("invalid snapshot pair".into()),
                }
            })
            .collect()
    }
    fn write(&self, seq: u64, files: &[(String, String)]) -> Result<(), String> {
        use crate::domain::json::{array, escape_json_str as quote};
        let json = array(files, |(file, src)| {
            format!("[{},{}]", quote(file), quote(src))
        });
        crate::atomic_write(&self.0.join(seq.to_string()), &json)
    }
}
pub fn stats(path: &str) -> Result<String, String> {
    let src = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let events = telemetry::read_jsonl(&src)?;
    Ok(telemetry::render_scorecard(&telemetry::analyze_telemetry(
        &events,
    )))
}

fn event(
    cli: &Config,
    report: &Report,
    elapsed: Duration,
    task_id: String,
    scope: String,
    seq: u64,
) -> Result<TelemetryEvent, String> {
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
    Ok(TelemetryEvent {
        schema: telemetry::SCHEMA.into(),
        timestamp_epoch_s: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs(),
        task_id,
        backtrack_tokens: 0,
        reopened_signatures: 0,
        run_id: format!("{}-{seq}", std::process::id()),
        seq,
        mode,
        duration_ms: u64::try_from(elapsed.as_millis()).map_err(|e| e.to_string())?,
        files_scanned: c.files_scanned,
        cargo_status: cargo.into(),
        complete: status != Verdict::ToolFailure,
        verdict: match status {
            Verdict::Clean => "clean",
            Verdict::Partial => "partial",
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
        scope,
        suppressed_rules: report.suppressed_rules.clone(),
        suppressed_ids: Vec::new(),
    })
}
pub fn append(
    path: &str,
    cli: &Config,
    report: &Report,
    elapsed: Duration,
    snapshots: &[(String, String)],
) -> Result<(), String> {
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
    let events = telemetry::read_jsonl(&log)?;
    let seq = events
        .iter()
        .map(|e| e.seq)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("telemetry sequence overflow")?;
    let task_id = std::env::current_dir()
        .map_err(io_error)?
        .display()
        .to_string();
    let scope = format!(
        "{:?} {} {:?}",
        cli.scope, report.coverage.scope_desc, cli.cargo_args
    );
    let prev = events.iter().rev().find(|e| e.task_id == task_id);
    let store = SnapshotStore::new(path, &task_id)?;
    let mut previous = match prev.filter(|e| e.scope == scope && e.complete) {
        Some(event) => store.read(event.seq)?,
        None => Vec::new(),
    };
    if cli.scope != crate::Scope::All {
        previous.retain(|(p, _)| snapshots.iter().any(|(f, _)| f == p));
    }
    let depth = telemetry::enrich_backtrack(&previous, snapshots);
    let mut event = event(cli, report, elapsed, task_id, scope, seq)?;
    event.backtrack_tokens = depth.total_backtrack_tokens;
    event.reopened_signatures = depth.reopened_pub_signatures;
    let line = telemetry::write_jsonl(&[event])?;
    if !log.is_empty() && !log.ends_with('\n') {
        file.write_all(b"\n").map_err(io_error)?;
    }
    store.write(seq, snapshots)?;
    file.write_all(line.as_bytes()).map_err(io_error)?;
    if let Some(prev) = prev {
        match fs::remove_file(store.0.join(prev.seq.to_string())) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            result => result.map_err(io_error)?,
        }
    }
    Ok(())
}
