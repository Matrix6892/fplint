//! Pure event codec and empirical statistics for ordered runs within each task.
use std::collections::BTreeMap;
pub const SCHEMA: &str = "fplint-telemetry-v1";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Fast,
    Full,
    Verify,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingFingerprint {
    pub stable_id: String,
    pub rule: String,
    pub file: String,
    pub line: usize,
}
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryEvent {
    pub schema: String,
    pub timestamp_epoch_s: u64,
    pub task_id: String,
    pub run_id: String,
    pub seq: u64,
    pub mode: Mode,
    pub duration_ms: u64,
    pub backtrack_tokens: usize,
    pub reopened_signatures: usize,
    pub files_scanned: usize,
    pub cargo_status: String,
    pub complete: bool,
    pub verdict: String,
    pub raw_clippy_bytes: usize,
    pub output_bytes: usize,
    pub est_tokens: usize,
    pub compression_ratio: f64,
    pub findings: Vec<FindingFingerprint>,
    pub changed_lines_per_file: Vec<(String, Vec<usize>)>,
    /// Fingerprint of scan roots, enabled analyzers and options. Identical file counts do not imply identical coverage.
    pub scope: String,
    pub suppressed_rules: Vec<String>,
    pub suppressed_ids: Vec<String>,
}
#[derive(Default, Debug)]
pub struct RuleScore {
    pub episodes: usize,
    /// Episode starts with an observed, comparable next run (percentage denominator).
    pub observed_episodes: usize,
    pub fixed_1shot: usize,
    pub persisted: usize,
    pub suppressed: usize,
    pub oscillated_aba: usize,
    pub unknown_scope_change: usize,
    pub p90_fix_turns: usize,
    pub mean_duration_ms: f64,
    pub p95_duration_ms: u64,
    pub compression_ratio: f64,
}
#[derive(Default, Debug)]
pub struct TelemetryScorecard {
    pub mean_backtrack_tokens: f64,
    pub max_backtrack_tokens: usize,
    pub p90_backtrack_tokens: usize,
    pub reopened_signatures: usize,
    pub per_rule: BTreeMap<String, RuleScore>,
}
#[derive(Debug, PartialEq, Eq)]
pub struct BacktrackMetrics {
    pub earliest_edit_token_idx: usize,
    pub prev_frontier_token_idx: usize,
    pub backtrack_tokens: usize,
    pub reopened_pub_signature: bool,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backtrack_counts_prefix_and_literal_edits() {
        let src = "pub fn f(x:i32)->i32{x+1}";
        assert_eq!(
            compute_backtrack_depth(src, &format!("{src} {}", "fn f2(){} ".repeat(25)))
                .backtrack_tokens,
            0
        );
        let edit = compute_backtrack_depth(src, &src.replace("x:i32", "x:u32"));
        assert!(edit.backtrack_tokens > 5 && edit.reopened_pub_signature);
        assert!(!compute_backtrack_depth(src, &src.replace("+1", "+2")).reopened_pub_signature);
    }
}

/// Split at 32 bits for an integer-to-float conversion without truncating large counters.
fn number(n: u64) -> f64 {
    let [a, b, c, d, e, f, g, h] = n.to_be_bytes();
    f64::from(u32::from_be_bytes([a, b, c, d])) * 4294967296.0
        + f64::from(u32::from_be_bytes([e, f, g, h]))
}
fn count(n: usize) -> f64 {
    number(u64::try_from(n).unwrap_or(u64::MAX))
}
pub fn percent(part: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        100.0 * count(part) / count(total)
    }
}

mod codec;
use super::diff::syntax::{words, Syntax};
pub use codec::{read_jsonl, write_jsonl};
use std::collections::BTreeSet;
/// Length-prefix each tuple component and token to avoid separator ambiguities.
pub fn stable_id(rule: &str, file: &str, anchor: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    let mut field = |bytes: &[u8]| {
        let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        for byte in len.to_le_bytes().iter().chain(bytes) {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    field(rule.as_bytes());
    field(file.as_bytes());
    for token in words(anchor) {
        field(token.text.as_bytes());
    }
    format!("{hash:016x}")
}
fn signatures(s: &Syntax) -> BTreeMap<Vec<String>, usize> {
    let mut sigs = BTreeMap::new();
    for i in 0..s.tokens.len() {
        if s.text(i) != "pub" {
            continue;
        }
        let mut j = i + 1;
        if s.text(j) == "(" {
            j = s.mate(j).map_or(j, |k| k + 1);
        }
        while matches!(
            s.text(j),
            "unsafe" | "async" | "const" | "extern" | "default"
        ) || s.text(j).starts_with('"')
        {
            j += 1;
        }
        if !matches!(s.text(j), "fn" | "enum" | "trait" | "struct") {
            continue;
        }
        let mut end = j + 1;
        while end < s.tokens.len() && !matches!(s.text(end), "{" | ";") {
            if matches!(s.text(end), "(" | "[") {
                end = s.mate(end).unwrap_or(end);
            }
            end += 1;
        }
        if matches!(s.text(j), "enum" | "struct") && s.text(end) == "{" {
            end = s.mate(end).map_or(end, |k| k + 1);
        }
        *sigs.entry(s.spell(i..end)).or_default() += 1;
    }
    sigs
}
/// Frontier and edit indices are zero-based token boundaries. Appends and trivia edits have zero depth.
pub fn compute_backtrack_depth(prev_src: &str, next_src: &str) -> BacktrackMetrics {
    let prev = Syntax::new(prev_src);
    let next = Syntax::new(next_src);
    let frontier = prev.tokens.len();
    let prefix = prev
        .tokens
        .iter()
        .zip(&next.tokens)
        .take_while(|(a, b)| a.text == b.text)
        .count();
    let reopened = prefix < frontier && {
        let after = signatures(&next);
        signatures(&prev)
            .iter()
            .any(|(sig, count)| after.get(sig).is_none_or(|n| n < count))
    };
    BacktrackMetrics {
        earliest_edit_token_idx: prefix,
        prev_frontier_token_idx: frontier,
        backtrack_tokens: frontier - prefix,
        reopened_pub_signature: reopened,
    }
}
#[derive(Default, Debug)]
pub struct BacktrackSummary {
    pub total_backtrack_tokens: usize,
    pub max_backtrack_tokens: usize,
    pub reopened_pub_signatures: usize,
    pub per_file: BTreeMap<String, BacktrackMetrics>,
}
pub fn enrich_backtrack(
    prev_snapshots: &[(String, String)],
    curr_snapshots: &[(String, String)],
) -> BacktrackSummary {
    let mut summary = BacktrackSummary::default();
    let mut files = BTreeMap::new();
    for (file, src) in prev_snapshots {
        files.insert(file, (src.as_str(), ""));
    }
    for (file, src) in curr_snapshots {
        files.entry(file).or_insert(("", "")).1 = src;
    }
    for (file, (before, after)) in files {
        let mut depth = compute_backtrack_depth(before, after);
        let mut reopened = 0;
        if depth.backtrack_tokens != 0 {
            let previous = super::seal::extract_contracts(file, before);
            let current = super::seal::extract_contracts(file, after);
            let mut counts = BTreeMap::new();
            for c in &current {
                *counts.entry((c.key(), &c.signature)).or_insert(0usize) += 1;
            }
            for c in &previous {
                let n = counts.entry((c.key(), &c.signature)).or_default();
                if *n == 0 {
                    reopened += 1;
                } else {
                    *n -= 1;
                }
            }
        }
        depth.reopened_pub_signature = reopened != 0;
        summary.reopened_pub_signatures += reopened;
        summary.total_backtrack_tokens += depth.backtrack_tokens;
        summary.max_backtrack_tokens = summary.max_backtrack_tokens.max(depth.backtrack_tokens);
        summary.per_file.insert(file.clone(), depth);
    }
    summary
}
fn usable(e: &TelemetryEvent) -> bool {
    e.complete
        && !matches!(
            e.verdict.as_str(),
            "tool_failure" | "tool-failure" | "error"
        )
        && matches!(
            e.cargo_status.as_str(),
            "ok" | "success" | "passed" | "skipped" | "no-clippy" | "not_run"
        )
}
fn comparable(a: &TelemetryEvent, b: &TelemetryEvent) -> bool {
    a.mode == b.mode
        && a.scope == b.scope
        && a.files_scanned == b.files_scanned
        && a.cargo_status == b.cargo_status
        && a.seq.checked_add(1) == Some(b.seq)
        && usable(a)
        && usable(b)
}
fn suppressed(e: &TelemetryEvent, f: &FindingFingerprint) -> bool {
    e.suppressed_ids.contains(&f.stable_id) || e.suppressed_rules.contains(&f.rule)
}
#[derive(Default)]
struct Samples {
    turns: Vec<usize>,
    durations: Vec<u64>,
    raw: f64,
    output: f64,
}
fn percentile<T: Ord + Copy + Default>(data: &mut [T], pct: usize) -> T {
    data.sort_unstable();
    data.get(
        data.len()
            .saturating_mul(pct)
            .div_ceil(100)
            .saturating_sub(1),
    )
    .copied()
    .unwrap_or_default()
}
struct Analysis {
    card: TelemetryScorecard,
    samples: BTreeMap<String, Samples>,
}
impl Analysis {
    fn session(&mut self, events: &[&TelemetryEvent]) {
        let ids: Vec<BTreeSet<&str>> = events
            .iter()
            .map(|e| e.findings.iter().map(|f| f.stable_id.as_str()).collect())
            .collect();
        let present = |idx: usize, id: &str| ids.get(idx).is_some_and(|set| set.contains(id));
        let mut ages: BTreeMap<&str, usize> = BTreeMap::new();
        for (i, &event) in events.iter().enumerate() {
            let prev = i.checked_sub(1).and_then(|j| events.get(j)).copied();
            let next = events.get(i + 1).copied();
            let mut seen = BTreeSet::new();
            let mut rules = BTreeSet::new();
            for f in &event.findings {
                if !seen.insert(f.stable_id.as_str()) {
                    continue;
                }
                let age = ages.entry(&f.stable_id).or_default();
                if prev.is_none_or(|p| {
                    !comparable(p, event) || !present(i.saturating_sub(1), &f.stable_id)
                }) {
                    *age = 0;
                }
                *age += 1;
                let rule = self.card.per_rule.entry(f.rule.clone()).or_default();
                let sample = self.samples.entry(f.rule.clone()).or_default();
                if *age == 1 {
                    rule.episodes += 1;
                }
                if rules.insert(&f.rule) {
                    sample.durations.push(event.duration_ms);
                    sample.raw += count(event.raw_clippy_bytes);
                    sample.output += count(event.output_bytes);
                }
                if let Some(b) = next {
                    let comparable_next = comparable(event, b);
                    let is_present = present(i + 1, &f.stable_id);
                    let returns = events
                        .get(i + 2)
                        .is_some_and(|c| comparable(b, c) && present(i + 2, &f.stable_id));
                    let newly_suppressed = suppressed(b, f) && !suppressed(event, f);
                    let step = if !comparable_next {
                        Step::ScopeChange {
                            disappeared: !is_present,
                        }
                    } else if is_present {
                        Step::Persisted
                    } else if newly_suppressed {
                        Step::Suppressed
                    } else {
                        Step::Fixed { returns }
                    };
                    transition(rule, sample, *age, step);
                }
            }
        }
    }
    fn finish(mut self) -> TelemetryScorecard {
        for (name, mut s) in self.samples {
            let r = self.card.per_rule.entry(name).or_default();
            r.p90_fix_turns = percentile(&mut s.turns, 90);
            r.mean_duration_ms =
                s.durations.iter().copied().map(number).sum::<f64>() / count(s.durations.len());
            r.p95_duration_ms = percentile(&mut s.durations, 95);
            if s.output > 0.0 {
                r.compression_ratio = s.raw / s.output;
            }
        }
        self.card
    }
}
enum Step {
    ScopeChange { disappeared: bool },
    Persisted,
    Suppressed,
    Fixed { returns: bool },
}
fn transition(r: &mut RuleScore, s: &mut Samples, age: usize, step: Step) {
    match step {
        Step::ScopeChange { disappeared } => {
            r.unknown_scope_change += usize::from(disappeared);
            return;
        }
        Step::Persisted => r.persisted += 1,
        Step::Suppressed => r.suppressed += 1,
        Step::Fixed { returns } => {
            r.fixed_1shot += usize::from(age == 1);
            s.turns.push(age);
            r.oscillated_aba += usize::from(returns);
        }
    }
    r.observed_episodes += usize::from(age == 1);
}
pub fn analyze_telemetry(events: &[TelemetryEvent]) -> TelemetryScorecard {
    let mut sessions = BTreeMap::<&str, Vec<&TelemetryEvent>>::new();
    for e in events {
        sessions.entry(&e.task_id).or_default().push(e);
    }
    let mut a = Analysis {
        card: TelemetryScorecard::default(),
        samples: BTreeMap::new(),
    };
    let mut depths = Vec::new();
    for session in sessions.values_mut() {
        session.sort_by_key(|e| e.seq);
        session.dedup_by(|a, b| a.seq == b.seq && a.run_id == b.run_id);
        for e in session.iter() {
            depths.push(e.backtrack_tokens);
            a.card.reopened_signatures += e.reopened_signatures;
        }
        a.session(session);
    }
    if !depths.is_empty() {
        a.card.mean_backtrack_tokens =
            depths.iter().copied().map(count).sum::<f64>() / count(depths.len());
        a.card.max_backtrack_tokens = depths.iter().copied().max().unwrap_or(0);
        a.card.p90_backtrack_tokens = percentile(&mut depths, 90);
    }
    a.finish()
}
pub fn render_scorecard(card: &TelemetryScorecard) -> String {
    let mut lines=vec!["rule episodes observed fixed_1shot% suppression% oscillation% persisted unknown_scope_change p90_fix_turns mean_ms p95_ms compression".to_owned()];
    for (name, r) in &card.per_rule {
        let pct = |n| percent(n, r.observed_episodes);
        lines.push(format!(
            "{name} {} {} {:.1} {:.1} {:.1} {} {} {} {:.1} {} {:.2}",
            r.episodes,
            r.observed_episodes,
            pct(r.fixed_1shot),
            pct(r.suppressed),
            pct(r.oscillated_aba),
            r.persisted,
            r.unknown_scope_change,
            r.p90_fix_turns,
            r.mean_duration_ms,
            r.p95_duration_ms,
            r.compression_ratio
        ));
    }
    lines.push(format!(
        "Backtrack Depth (mean / max / p90): {:.1} / {} / {} tokens",
        card.mean_backtrack_tokens, card.max_backtrack_tokens, card.p90_backtrack_tokens
    ));
    lines.push(format!("Reopened Contracts: {}", card.reopened_signatures));
    lines.join("\n")
}
#[cfg(test)]
mod episodes {
    use super::*;
    fn event(seq: u64, present: bool) -> TelemetryEvent {
        let f = FindingFingerprint {
            stable_id: stable_id("panic", "a.rs", "fn work"),
            rule: "panic".into(),
            file: "a.rs".into(),
            line: 8,
        };
        TelemetryEvent {
            schema: SCHEMA.into(),
            timestamp_epoch_s: u64::MAX,
            task_id: "task\u{7}".into(),
            run_id: seq.to_string(),
            seq,
            mode: Mode::Full,
            duration_ms: seq * 10,
            backtrack_tokens: 0,
            reopened_signatures: 0,
            files_scanned: 2,
            cargo_status: "ok".into(),
            complete: true,
            verdict: "clean".into(),
            raw_clippy_bytes: 90,
            output_bytes: 15,
            est_tokens: 4,
            compression_ratio: 6.0,
            findings: present.then_some(f).into_iter().collect(),
            changed_lines_per_file: vec![("quote\"\n\\🦀.rs".into(), vec![3, 6])],
            scope: "full src".into(),
            suppressed_ids: vec![],
            suppressed_rules: vec![],
        }
    }
    #[test]
    fn jsonl_roundtrip_and_errors() {
        let events = [event(1, true), event(2, false)];
        let text = write_jsonl(&events).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert_eq!(read_jsonl(&text).unwrap(), events);
        let legacy = text
            .replace("\"backtrack_tokens\":0,", "")
            .replace("\"reopened_signatures\":0,", "");
        assert_ne!(legacy, text);
        assert_eq!(read_jsonl(&legacy).unwrap(), events);
        for bad in [
            text.replace("telemetry-v1", "telemetry-v2"),
            text.replace("\"full\"", "false"),
            format!("{text}{{"),
        ] {
            assert!(read_jsonl(&bad).is_err());
        }
    }
    #[test]
    fn stable_ids_and_observed_episodes() {
        let a = event(1, true);
        let mut b = event(2, true);
        b.findings[0].line += 100;
        assert_eq!(
            a.findings[0].stable_id,
            stable_id("panic", "a.rs", "\nfn  work // details")
        );
        let card = analyze_telemetry(&[event(5, false), b, event(3, false), a, event(4, true)]);
        let s = &card.per_rule["panic"];
        assert_eq!(
            (
                s.episodes,
                s.persisted,
                s.fixed_1shot,
                s.oscillated_aba,
                s.p90_fix_turns
            ),
            (2, 1, 1, 1, 2)
        );
        assert_eq!(
            (s.mean_duration_ms, s.p95_duration_ms, s.compression_ratio),
            (70.0 / 3.0, 40, 6.0)
        );
        assert!(render_scorecard(&card).contains("panic 2 2 50.0 0.0 50.0"));
    }
    #[test]
    fn failed_or_changed_scope_is_unknown() {
        let mut disabled = event(2, false);
        disabled.cargo_status = "no-clippy".into();
        let mut failed = event(2, false);
        failed.complete = false;
        let mut scope = event(2, false);
        scope.scope = "changed only".into();
        for b in [disabled, failed, scope] {
            let card = analyze_telemetry(&[event(1, true), b, event(3, true)]);
            let s = &card.per_rule["panic"];
            assert_eq!(
                (s.unknown_scope_change, s.fixed_1shot, s.oscillated_aba),
                (1, 0, 0)
            );
        }
    }
    #[test]
    fn suppression_evidence_and_task_isolation() {
        let mut b = event(2, false);
        b.suppressed_rules.push("panic".into());
        let mut c = event(3, false);
        c.task_id = "elsewhere".into();
        let card = analyze_telemetry(&[event(1, true), c, b]);
        let s = &card.per_rule["panic"];
        assert_eq!(
            (s.suppressed, s.fixed_1shot, s.observed_episodes),
            (1, 0, 1)
        );
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    #[test]
    fn summary_counts_each_signature_and_file_depth() {
        let before = vec![
            ("a.rs".into(), "pub type A=u8; pub fn b(){}".into()),
            ("b.rs".into(), "pub struct S;".into()),
        ];
        let after = vec![
            ("a.rs".into(), "pub type A=u16; pub fn b(x:A){}".into()),
            ("c.rs".into(), "pub enum C {}".into()),
        ];
        let summary = enrich_backtrack(&before, &after);
        assert_eq!(summary.reopened_pub_signatures, 3);
        assert_eq!(
            summary.max_backtrack_tokens,
            summary.per_file["a.rs"].backtrack_tokens
        );
        assert_eq!(
            summary.total_backtrack_tokens,
            summary.max_backtrack_tokens + summary.per_file["b.rs"].backtrack_tokens
        );
        assert_eq!(summary.per_file["c.rs"].backtrack_tokens, 0);
    }
}
