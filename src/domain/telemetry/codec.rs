use super::{FindingFingerprint, Mode, TelemetryEvent, SCHEMA};
use crate::domain::json::{self, Json};

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}
fn array(items: impl Iterator<Item = String>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(","))
}
fn object(fields: &[(&str, String)]) -> String {
    let body = fields
        .iter()
        .map(|(k, v)| format!("{}:{v}", quote(k)))
        .collect::<Vec<_>>();
    format!("{{{}}}", body.join(","))
}
fn finding(f: &FindingFingerprint) -> String {
    object(&[
        ("stable_id", quote(&f.stable_id)),
        ("rule", quote(&f.rule)),
        ("file", quote(&f.file)),
        ("line", f.line.to_string()),
    ])
}
fn encode(e: &TelemetryEvent) -> Result<String, String> {
    if e.schema != SCHEMA {
        return Err(format!("unsupported telemetry schema {}", e.schema));
    }
    if !e.compression_ratio.is_finite() || e.compression_ratio < 0.0 {
        return Err("invalid compression_ratio".into());
    }
    let mode = match e.mode {
        Mode::Fast => "fast",
        Mode::Full => "full",
        Mode::Verify => "verify",
    };
    let changes = e.changed_lines_per_file.iter().map(|(file, lines)| {
        array([quote(file), array(lines.iter().map(usize::to_string))].into_iter())
    });
    Ok(object(&[
        ("schema", quote(&e.schema)),
        ("timestamp_epoch_s", e.timestamp_epoch_s.to_string()),
        ("task_id", quote(&e.task_id)),
        ("run_id", quote(&e.run_id)),
        ("seq", e.seq.to_string()),
        ("mode", quote(mode)),
        ("duration_ms", e.duration_ms.to_string()),
        ("backtrack_tokens", e.backtrack_tokens.to_string()),
        ("reopened_signatures", e.reopened_signatures.to_string()),
        ("files_scanned", e.files_scanned.to_string()),
        ("cargo_status", quote(&e.cargo_status)),
        ("complete", e.complete.to_string()),
        ("verdict", quote(&e.verdict)),
        ("raw_clippy_bytes", e.raw_clippy_bytes.to_string()),
        ("output_bytes", e.output_bytes.to_string()),
        ("est_tokens", e.est_tokens.to_string()),
        ("compression_ratio", e.compression_ratio.to_string()),
        ("findings", array(e.findings.iter().map(finding))),
        ("changed_lines_per_file", array(changes)),
        ("scope", quote(&e.scope)),
        (
            "suppressed_rules",
            array(e.suppressed_rules.iter().map(|s| quote(s))),
        ),
        (
            "suppressed_ids",
            array(e.suppressed_ids.iter().map(|s| quote(s))),
        ),
    ]))
}
pub fn write_jsonl(events: &[TelemetryEvent]) -> Result<String, String> {
    let mut out = String::new();
    for e in events {
        out.push_str(&encode(e)?);
        out.push('\n');
    }
    Ok(out)
}
fn field<'a>(j: &'a Json, k: &str) -> Result<&'a Json, String> {
    j.get(k).ok_or_else(|| format!("missing {k}"))
}
fn string(j: &Json, k: &str) -> Result<String, String> {
    field(j, k)?
        .text()
        .map(str::to_owned)
        .ok_or_else(|| format!("invalid {k}"))
}
fn numeric<T: std::str::FromStr>(j: &Json, k: &str) -> Result<T, String> {
    if let Json::Num(n) = field(j, k)? {
        if let Ok(v) = n.parse() {
            return Ok(v);
        }
    }
    Err(format!("invalid {k}"))
}
fn optional_count(j: &Json, k: &str) -> Result<usize, String> {
    match j.get(k) {
        Some(_) => numeric(j, k),
        None => Ok(0),
    }
}
fn list(j: &Json) -> Result<&[Json], String> {
    match j {
        Json::Arr(values) => Ok(values),
        Json::Bool(_) | Json::Obj(_) | Json::Str(_) | Json::Num(_) | Json::Null => {
            Err("expected array".into())
        }
    }
}
fn strings(j: &Json, k: &str) -> Result<Vec<String>, String> {
    let Some(v) = j.get(k) else {
        return Ok(Vec::new());
    };
    list(v)?
        .iter()
        .map(|e| {
            e.text()
                .map(str::to_owned)
                .ok_or_else(|| format!("invalid {k}"))
        })
        .collect()
}
fn parse_finding(j: &Json) -> Result<FindingFingerprint, String> {
    Ok(FindingFingerprint {
        stable_id: string(j, "stable_id")?,
        rule: string(j, "rule")?,
        file: string(j, "file")?,
        line: numeric(j, "line")?,
    })
}
fn changed(j: &Json) -> Result<(String, Vec<usize>), String> {
    let [Json::Str(path), lines] = list(j)? else {
        return Err("expected [file, lines]".into());
    };
    let lines = list(lines)?
        .iter()
        .map(|i| i.number().ok_or_else(|| "invalid changed line".to_owned()))
        .collect::<Result<_, _>>()?;
    Ok((path.clone(), lines))
}
fn decode(line: &str) -> Result<TelemetryEvent, String> {
    let j = json::parse(line).map_err(|e| format!("invalid JSON at byte {}", e.at))?;
    let schema = string(&j, "schema")?;
    if schema != SCHEMA {
        return Err(format!("unsupported telemetry schema {schema}"));
    }
    let mode = match field(&j, "mode")?.text() {
        Some("fast") => Mode::Fast,
        Some("full") => Mode::Full,
        Some("verify") => Mode::Verify,
        _ => return Err("invalid mode".into()),
    };
    let Json::Bool(complete) = field(&j, "complete")? else {
        return Err("invalid complete".into());
    };
    let compression_ratio: f64 = numeric(&j, "compression_ratio")?;
    if !compression_ratio.is_finite() || compression_ratio < 0.0 {
        return Err("invalid compression_ratio".into());
    }
    Ok(TelemetryEvent {
        schema,
        timestamp_epoch_s: numeric(&j, "timestamp_epoch_s")?,
        task_id: string(&j, "task_id")?,
        run_id: string(&j, "run_id")?,
        seq: numeric(&j, "seq")?,
        mode,
        duration_ms: numeric(&j, "duration_ms")?,
        backtrack_tokens: optional_count(&j, "backtrack_tokens")?,
        reopened_signatures: optional_count(&j, "reopened_signatures")?,
        files_scanned: numeric(&j, "files_scanned")?,
        cargo_status: string(&j, "cargo_status")?,
        complete: *complete,
        verdict: string(&j, "verdict")?,
        raw_clippy_bytes: numeric(&j, "raw_clippy_bytes")?,
        output_bytes: numeric(&j, "output_bytes")?,
        est_tokens: numeric(&j, "est_tokens")?,
        compression_ratio,
        findings: list(field(&j, "findings")?)?
            .iter()
            .map(parse_finding)
            .collect::<Result<_, _>>()?,
        changed_lines_per_file: list(field(&j, "changed_lines_per_file")?)?
            .iter()
            .map(changed)
            .collect::<Result<_, _>>()?,
        scope: j
            .get("scope")
            .map(|_| string(&j, "scope"))
            .transpose()?
            .unwrap_or_default(),
        suppressed_rules: strings(&j, "suppressed_rules")?,
        suppressed_ids: strings(&j, "suppressed_ids")?,
    })
}
pub fn read_jsonl(text: &str) -> Result<Vec<TelemetryEvent>, String> {
    text.lines()
        .enumerate()
        .filter(|(_, s)| !s.trim().is_empty())
        .map(|(i, line)| decode(line).map_err(|err| format!("telemetry line {}: {err}", i + 1)))
        .collect()
}
