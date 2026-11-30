//! Generate one source edit per candidate and classify externally observed test runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutant {
    pub id: String,
    pub file: String,
    pub line: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    pub original: String,
    pub replacement: String,
    pub description: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationOutcome {
    Killed,
    Survived,
    Uncompilable,
    TimedOut,
}
#[derive(Debug, Default, PartialEq)]
pub struct MutationReport {
    pub total: usize,
    pub killed: usize,
    pub survived: usize,
    pub uncompilable: usize,
    pub timed_out: usize,
    pub survival_rate_pct: f64,
    pub surviving_mutants: Vec<Mutant>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum CounterfactualResult {
    ConfirmedRegression,
    FailedToFailOnBase,
    FailedOnNew,
    Inconclusive(String),
}
#[derive(Debug, PartialEq, Eq)]
pub enum TestRun {
    Passed,
    Failed,
    Inconclusive(String),
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changed_lines_only() {
        let src = "fn price(x:i32)->bool{\n // true\n x >= 1\n}";
        let ms = generate_mutants("a.rs", src, &[2, 3]);
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].apply(src), src.replace(">=", ">"));
        assert!(generate_mutants("a.rs", src, &[]).is_empty());
    }
}

use super::diff::syntax::Syntax;
use std::collections::BTreeSet;
impl Mutant {
    /// Offsets apply only to the source snapshot the generator inspected.
    pub fn apply(&self, src: &str) -> String {
        let mut mutated = src.to_owned();
        if src.get(self.byte_start..self.byte_end) == Some(self.original.as_str()) {
            mutated.replace_range(self.byte_start..self.byte_end, &self.replacement);
        }
        mutated
    }
    pub fn render_survivor(&self) -> String {
        format!(
            "{}:{} SURVIVED mutant ({} → {}): all tests still passed → {}",
            self.file,
            self.line,
            self.original.replace(['\n', '\r'], " "),
            self.replacement.replace(['\n', '\r'], " "),
            self.description
        )
    }
}
fn binary_operand(s: &Syntax, i: usize) -> bool {
    let prev = s.text(i.saturating_sub(1));
    !matches!(prev, "return" | "if" | "while" | "let" | "mut" | "as" | "match")
        && (matches!(prev, ")" | "]" | "?") || prev.ends_with(|c: char| c.is_alphanumeric() || c == '_'))
}
fn operator(s: &Syntax, i: usize) -> Option<(usize, &'static str, &'static str)> {
    let t = s.tokens.get(i)?;
    let n = s.tokens.get(i + 1)?;
    let joint = t.end == n.start;
    let boundary = "add boundary test for exact equality";
    if !binary_operand(s, i) {
        return None;
    }
    if joint {
        match (t.text.as_str(), n.text.as_str()) {
            (">", "=") => return Some((i + 1, ">", boundary)),
            ("<", "=") => return Some((i + 1, "<", boundary)),
            ("=", "=") => return Some((i + 1, "!=", "test equal and unequal operands")),
            ("!", "=") => return Some((i + 1, "==", "test equal and unequal operands")),
            ("&", "&") => return Some((i + 1, "||", "test mixed boolean operands")),
            ("|", "|") => return Some((i + 1, "&&", "test mixed boolean operands")),
            (">", ">") | ("<", "<") => return None,
            _ => {}
        }
    }
    match (t.text.as_str(), n.text.as_str()) {
        ("+", "1") => Some((i, "-", "test the increment boundary")),
        ("-", "1") => Some((i, "+", "test the decrement boundary")),
        (">", rhs) | ("<", rhs) if rhs.starts_with(|c: char| c.is_alphanumeric() || c == '_') => {
            Some((i, if t.text == ">" { ">=" } else { "<=" }, boundary))
        }
        _ => None,
    }
}
fn candidate(s: &Syntax, i: usize) -> Option<(usize, &'static str, &'static str)> {
    match s.text(i) {
        "true" => Some((i, "false", "assert the boolean outcome")),
        "false" => Some((i, "true", "assert the boolean outcome")),
        name @ ("saturating_add" | "saturating_sub" | "checked_add" | "checked_sub")
            if i > 0 && s.text(i - 1) == "." && s.text(i + 1) == "(" =>
        {
            Some((
                i,
                match name {
                    "saturating_add" => "saturating_sub",
                    "saturating_sub" => "saturating_add",
                    "checked_add" => "checked_sub",
                    _ => "checked_add",
                },
                "test the arithmetic boundary",
            ))
        }
        _ => operator(s, i),
    }
}
fn make(file: &str, src: &str, s: &Syntax, start: usize, end: usize, edit: (&str, &str)) -> Option<Mutant> {
    let a = s.tokens.get(start)?;
    let b = s.tokens.get(end)?;
    Some(Mutant {
        id: format!("{file}@{}-{}:{}", a.start, b.end, edit.0),
        file: file.to_owned(),
        line: a.line,
        byte_start: a.start,
        byte_end: b.end,
        original: src.get(a.start..b.end)?.to_owned(),
        replacement: edit.0.to_owned(),
        description: edit.1.to_owned(),
    })
}
fn guard(s: &Syntax, i: usize, src: &str, changed: &BTreeSet<usize>, file: &str) -> Option<Mutant> {
    let start = i + 1;
    let open = s.body_open(start)?;
    if open == start || s.text(open + 1) != "return" || s.text(open + 2) != "Err" || s.text(open + 3) != "(" {
        return None;
    }
    let span = s.tokens.get(start..open)?;
    if span.iter().any(|t| !changed.contains(&t.line) || t.text == "let")
        || s.excluded.get(start..open)?.contains(&true)
    {
        return None;
    }
    let expr = src.get(span.first()?.start..span.last()?.end)?;
    make(
        file,
        src,
        s,
        start,
        open - 1,
        (&format!("!({expr})"), "exercise the early error guard"),
    )
}
/// Skip type arguments and local type annotations. An ambiguous operator is
/// less valuable than an executable one with an accurate location.
fn type_end(s: &Syntax, i: usize, end: usize) -> Option<usize> {
    if s.text(i) == ":" && s.text(i + 1) != ":" && (i == 0 || s.text(i - 1) != ":") {
        return (i + 1..end).find(|j| matches!(s.text(*j), "=" | ";" | "," | "}"));
    }
    if s.text(i) == "<" && i > 0 && s.text(i - 1) == ":" {
        let mut level = 1;
        for j in i + 1..end {
            match s.text(j) {
                "<" => level += 1,
                ">" => {
                    level -= 1;
                    if level == 0 {
                        return Some(j + 1);
                    }
                }
                _ => {}
            }
        }
        return Some(end);
    }
    None
}
pub fn generate_mutants(file: &str, src: &str, changed_lines: &[usize]) -> Vec<Mutant> {
    if changed_lines.is_empty() || file.split('/').any(|part| part == "tests") {
        return Vec::new();
    }
    let s = Syntax::new(src);
    let changed: BTreeSet<usize> = changed_lines.iter().copied().collect();
    let mut mutants = Vec::new();
    for f in s.functions.iter().filter(|f| !f.test) {
        let mut i = f.body.start;
        while i < f.body.end {
            if let Some(next) = type_end(&s, i, f.body.end) {
                i = next;
                continue;
            }
            if s.excluded.get(i) == Some(&false) && s.tokens.get(i).is_some_and(|t| changed.contains(&t.line))
            {
                if s.text(i) == "if" {
                    mutants.extend(guard(&s, i, src, &changed, file));
                } else if let Some((end, replacement, description)) = candidate(&s, i) {
                    mutants.extend(make(file, src, &s, i, end, (replacement, description)));
                    i = end;
                }
            }
            i += 1;
        }
    }
    mutants.sort_by_key(|m| (m.byte_start, m.byte_end));
    mutants.dedup_by(|a, b| a.id == b.id);
    mutants
}
/// Survival rate is the percentage of killed or surviving mutants that survived.
/// Compilation errors and timeouts are reported separately.
pub fn summarize_mutations(results: Vec<(Mutant, MutationOutcome)>) -> MutationReport {
    let mut report = MutationReport {
        total: results.len(),
        ..MutationReport::default()
    };
    for (m, outcome) in results {
        match outcome {
            MutationOutcome::Killed => report.killed += 1,
            MutationOutcome::Survived => report.surviving_mutants.push(m),
            MutationOutcome::Uncompilable => report.uncompilable += 1,
            MutationOutcome::TimedOut => report.timed_out += 1,
        }
    }
    report.survived = report.surviving_mutants.len();
    report.survival_rate_pct = super::telemetry::percent(report.survived, report.survived + report.killed);
    report
}
pub fn counterfactual_result(base: TestRun, new: TestRun) -> CounterfactualResult {
    match (base, new) {
        (_, TestRun::Inconclusive(reason)) | (TestRun::Inconclusive(reason), _) => {
            CounterfactualResult::Inconclusive(reason)
        }
        (_, TestRun::Failed) => CounterfactualResult::FailedOnNew,
        (TestRun::Passed, TestRun::Passed) => CounterfactualResult::FailedToFailOnBase,
        (TestRun::Failed, TestRun::Passed) => CounterfactualResult::ConfirmedRegression,
    }
}
#[cfg(test)]
mod verification {
    use super::*;
    #[test]
    fn eligible_mutants_typecheck() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let src = r##"
#[doc="true <= false"] pub fn gate(x:i32,y:i32)->Result<bool,()>{
    // true && false
    let _literal=r#"true && false"#;
    #[cfg_attr(test,allow(unused_variables))] let a=x.saturating_add(1)-1;
    let b=y.saturating_sub(1).checked_add(0).and_then(|v|v.checked_sub(0)).ok_or(())?+1;
    if x >= y { return Err(()); }
    Ok((a == b || x != y) && (a <= b || a < b || a > b) && true || false)
}
#[test] fn test_code(){ assert!(true); }
#[cfg(test)] mod tests { pub fn helper(x:i32)->bool {x>1} }
"##;
        let mutants = generate_mutants("a.rs", src, &(1..20).collect::<Vec<_>>());
        let operators: BTreeSet<_> = mutants.iter().map(|m| m.original.as_str()).collect();
        assert_eq!(
            operators,
            BTreeSet::from([
                "saturating_add",
                "saturating_sub",
                "checked_add",
                "checked_sub",
                "-",
                "+",
                "x >= y",
                ">=",
                "==",
                "!=",
                "<=",
                ">",
                "<",
                "||",
                "&&",
                "true",
                "false"
            ])
        );
        // Compile the entire set in one rustc process, with an isolated module per mutant.
        let mut all = String::new();
        for (i, m) in mutants.iter().enumerate() {
            assert!((5..=8).contains(&m.line), "{m:?}");
            all.push_str(&format!("mod m{i} {{ {} }}\n", m.apply(src)));
        }
        let mut child = Command::new("rustc")
            .args([
                "--crate-name",
                "mutants",
                "--crate-type",
                "lib",
                "--emit=metadata=-",
                "-A",
                "warnings",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(all.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
    }
    #[test]
    fn score_only_executed_tests() {
        let m = generate_mutants("price.rs", "fn valid(x:i32)->bool{x>=1}", &[1]).remove(0);
        assert_eq!(m.render_survivor(),"price.rs:1 SURVIVED mutant (>= → >): all tests still passed → add boundary test for exact equality");
        let outcomes = [
            MutationOutcome::Survived,
            MutationOutcome::Killed,
            MutationOutcome::Killed,
            MutationOutcome::TimedOut,
            MutationOutcome::Uncompilable,
        ];
        let report = summarize_mutations(outcomes.into_iter().map(|o| (m.clone(), o)).collect());
        assert_eq!(
            (
                report.total,
                report.survived,
                report.killed,
                report.uncompilable,
                report.timed_out
            ),
            (5, 1, 2, 1, 1)
        );
        assert_eq!(report.survival_rate_pct, 100.0 / 3.0);
        assert_eq!(summarize_mutations(Vec::new()).survival_rate_pct, 0.0);
    }
    #[test]
    fn counterfactual_matrix() {
        assert_eq!(
            counterfactual_result(TestRun::Failed, TestRun::Passed),
            CounterfactualResult::ConfirmedRegression
        );
        assert_eq!(
            counterfactual_result(TestRun::Passed, TestRun::Passed),
            CounterfactualResult::FailedToFailOnBase
        );
        assert_eq!(
            counterfactual_result(TestRun::Passed, TestRun::Failed),
            CounterfactualResult::FailedOnNew
        );
        assert_eq!(
            counterfactual_result(TestRun::Inconclusive("timeout".into()), TestRun::Passed),
            CounterfactualResult::Inconclusive("timeout".into())
        );
    }
}

#[cfg(test)]
mod exclusions {
    use super::*;
    #[test]
    fn excludes_macro_definitions_cfg_statements_type_arguments_and_test_crates() {
        let src = r#"macro_rules! definition {()=>{fn fake()->bool{true}};}
fn f()->bool{
    #[cfg(all(unix, test))] { let _ = true; }
    let x:Vec<bool> = Vec::<bool>::new();
    x.is_empty() && false
}"#;
        let ms = generate_mutants("src/lib.rs", src, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(
            ms.iter().map(|m| m.original.as_str()).collect::<Vec<_>>(),
            ["&&", "false"]
        );
        assert!(generate_mutants("tests/integration.rs", src, &[5]).is_empty());
        assert!(generate_mutants("src/lib.rs", &format!("#![cfg(test)]\n{src}"), &[6]).is_empty());
    }
}

pub struct PriorImplementation {
    pub source: Option<String>,
    pub tests: Vec<String>,
}

fn module_path(s: &Syntax, token: usize) -> Vec<&str> {
    s.modules
        .iter()
        .filter(|(_, body)| body.contains(&token))
        .map(|(name, _)| name.as_str())
        .collect()
}

fn harness_tests(s: &Syntax) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut tests = std::collections::BTreeMap::new();
    for f in s.functions.iter().filter(|f| f.harness_test) {
        let mut path = module_path(s, f.start);
        path.push(&f.name);
        tests.insert(path.join("::"), s.spell(f.start..f.body.end + 1));
    }
    tests
}

// Identify the declaration after its attribute token trees. Matching an existing
// item keeps it on the same side of any lexically scoped macro definitions.
fn item_key(s: &Syntax, item: &std::ops::Range<usize>) -> Vec<String> {
    let mut first = item.start;
    while s.text(first) == "#" {
        let Some(end) = s.mate(first + 1) else { break };
        first = end + 1;
    }
    let mut key = module_path(s, first)
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    key.extend(s.spell(first..item.end.min(first + 3)));
    key
}

/// Owns I₀ + T₁. Keep integration test crates whole. For mixed sources remove the
/// base test items, then insert candidate items into the corresponding inline module.
pub fn prior_implementation(file: &str, old: Option<&str>, new: Option<&str>) -> PriorImplementation {
    let before = old.unwrap_or_default();
    let after = new.unwrap_or_default();
    let base = Syntax::new(before);
    let candidate = Syntax::new(after);
    let previous = harness_tests(&base);
    let tests = harness_tests(&candidate)
        .into_iter()
        .filter(|(name, body)| previous.get(name) != Some(body))
        .map(|(name, _)| name)
        .collect();
    if candidate.test_crate || file.split('/').any(|s| s == "tests") {
        return PriorImplementation {
            source: new.map(str::to_owned),
            tests,
        };
    }
    let mut edits = Vec::new();
    let mut slots = std::collections::BTreeMap::new();
    for item in &base.test_items {
        slots.insert(item_key(&base, item), edits.len());
        edits.push((
            base.tokens[item.start].start..base.tokens[item.end - 1].end,
            String::new(),
        ));
    }
    for item in &candidate.test_items {
        let text = &after[candidate.tokens[item.start].start..candidate.tokens[item.end - 1].end];
        if let Some(slot) = slots.remove(&item_key(&candidate, item)) {
            edits[slot].1 = text.to_owned();
            continue;
        }
        let path = module_path(&candidate, item.start);
        let insert = if path.is_empty() {
            before.len()
        } else if let Some((_, body)) = base.modules.iter().find(|(_, r)| {
            module_path(&base, r.start) == path && !base.test_items.iter().any(|i| i.contains(&r.start))
        }) {
            base.tokens[body.end].start
        } else {
            // The enclosing production module does not exist on base.
            continue;
        };
        edits.push((insert..insert, format!("\n{text}\n")));
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut source = before.to_owned();
    for (span, replacement) in edits.into_iter().rev() {
        source.replace_range(span, &replacement);
    }
    PriorImplementation {
        source: (old.is_some() || !source.is_empty()).then_some(source),
        tests,
    }
}
