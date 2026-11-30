#[derive(Debug, PartialEq, Eq)]
pub enum IntegrityKind {
    DeletedTest,
    ChangedAssertion,
    IgnoredTest,
    WeakAssertion,
    EmptyTest,
    HiddenProduction,
}
#[derive(Debug, PartialEq, Eq)]
pub struct TestIntegrityNotice {
    pub file: String,
    pub test: String,
    pub line: usize,
    pub kind: IntegrityKind,
}
#[cfg(test)]
mod tests {
    use super::*;
    fn kinds(old: &str, new: &str) -> Vec<IntegrityKind> {
        audit_test_integrity("src/lib.rs", Some(old), Some(new))
            .into_iter()
            .map(|n| n.kind)
            .collect()
    }
    #[test]
    fn literal_changes_inside_multiline_assertions() {
        let old = "#[tokio::test] async fn price(){ assert_eq!(\n total(),\n 90\n); }";
        assert_eq!(
            kinds(old, &old.replace("90", "100")),
            vec![IntegrityKind::ChangedAssertion]
        );
    }
    #[test]
    fn moving_formatting_and_strengthening() {
        let old = "#[rstest] fn left(){assert!(x >= 0);}";
        let moved = "mod moved { #[rstest] fn right() { assert!( x >= 0 ); } }";
        assert!(kinds(old, moved).is_empty());
        assert!(kinds(old, &old.replace(">=", ">")).is_empty());
    }
}

use super::syntax::{Function, Syntax};
pub(super) fn assertion_macro(name: &str) -> bool {
    matches!(
        name,
        "assert"
            | "assert_eq"
            | "assert_ne"
            | "debug_assert"
            | "debug_assert_eq"
            | "debug_assert_ne"
    )
}
#[derive(PartialEq, Eq)]
struct Check {
    name: String,
    args: Vec<Vec<String>>,
    line: usize,
}
impl Check {
    fn same(&self, other: &Self) -> bool {
        self.name == other.name && self.args == other.args
    }
    fn weak(&self) -> bool {
        let Some(a) = self.args.first() else {
            return false;
        };
        let b = self.args.get(1);
        match self.name.as_str() {
            "assert" | "debug_assert" => a == &["true"],
            "assert_eq" | "debug_assert_eq" => {
                b == Some(a)
                    && a.iter()
                        .all(|w| !matches!(w.as_str(), "(" | "!" | "{" | "="))
            }
            "assert_ne" | "debug_assert_ne" => b.is_some_and(|b| {
                (a == &["true"] && b == &["false"]) || (a == &["false"] && b == &["true"])
            }),
            _ => false,
        }
    }
    fn preserves(&self, old: &Self) -> bool {
        if self.same(old) {
            return true;
        }
        if self.name != "assert" || old.name != "assert" {
            return false;
        }
        let (Some(a), Some(b)) = (self.args.first(), old.args.first()) else {
            return false;
        };
        if a.starts_with(b)
            && a.get(b.len()..b.len() + 2).is_some_and(|w| w == ["&", "&"])
            && !a.windows(2).any(|w| w == ["|", "|"])
        {
            return true;
        }
        b.windows(2).enumerate().any(|(i, w)| {
            matches!(w,[op,eq] if matches!(op.as_str(),"<"|">") && eq=="=")
                && !b
                    .iter()
                    .any(|t| matches!(t.as_str(), "!" | "(" | "{" | "["))
                && b.len() == a.len() + 1
                && b.get(..=i) == a.get(..=i)
                && b.get(i + 2..) == a.get(i + 1..)
        })
    }
}
fn check(s: &Syntax, i: usize) -> Option<Check> {
    if !assertion_macro(s.text(i)) || s.text(i + 1) != "!" {
        return None;
    }
    let end = s.mate(i + 2)?;
    let mut args = Vec::new();
    let mut start = i + 3;
    let mut at = start;
    while at < end {
        if s.text(at) == "," {
            args.push(s.spell(start..at));
            start = at + 1;
        }
        if let Some(close) = s.mate(at).filter(|j| *j > at) {
            at = close;
        }
        at += 1;
    }
    if start < end {
        args.push(s.spell(start..end));
    }
    // A diagnostic message does not change the predicate.
    args.truncate(
        if s.text(i).ends_with("_eq") || s.text(i).ends_with("_ne") {
            2
        } else {
            1
        },
    );
    Some(Check {
        name: s.text(i).to_owned(),
        args,
        line: s.tokens.get(i)?.line,
    })
}
/// Half-open UTF-8 offsets into the exact input snapshot, including delimiters.
#[derive(Debug, PartialEq, Eq)]
pub struct TestFunction {
    pub name: String,
    pub line: usize,
    pub body: std::ops::Range<usize>,
    pub assertions: Vec<std::ops::Range<usize>>,
}
pub fn test_functions(src: &str) -> Vec<TestFunction> {
    let s = Syntax::new(src);
    s.functions
        .iter()
        .filter(|f| f.test)
        .filter_map(|f| {
            let start = s.tokens.get(f.body.start.checked_sub(1)?)?.start;
            let end = s.tokens.get(f.body.end)?.end;
            let assertions = assertion_indices(&s, f)
                .into_iter()
                .filter_map(|i| {
                    let close = s.mate(i + 2)?;
                    Some(s.tokens.get(i)?.start..s.tokens.get(close)?.end)
                })
                .collect();
            Some(TestFunction {
                name: f.name.clone(),
                line: f.line,
                body: start..end,
                assertions,
            })
        })
        .collect()
}
fn assertion_indices(s: &Syntax, f: &Function) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = f.body.start;
    while i < f.body.end {
        if s.text(i + 1) == "!" && matches!(s.text(i + 2), "(" | "[" | "{") {
            if let Some(end) = s.mate(i + 2) {
                if assertion_macro(s.text(i)) {
                    out.push(i);
                }
                i = end;
            }
        }
        i += 1;
    }
    out
}
struct Test {
    name: String,
    body: Vec<String>,
    checks: Vec<Check>,
    ignores: Vec<Vec<String>>,
    line: usize,
}
impl Test {
    fn from(s: &Syntax, f: &Function) -> Self {
        Self {
            name: f.name.clone(),
            body: s.spell(f.body.clone()),
            checks: assertion_indices(s, f)
                .into_iter()
                .filter_map(|i| check(s, i))
                .collect(),
            ignores: f.ignores.clone(),
            line: f.line,
        }
    }
    fn notice(&self, file: &str, line: usize, kind: IntegrityKind) -> TestIntegrityNotice {
        TestIntegrityNotice {
            file: file.to_owned(),
            test: self.name.clone(),
            line,
            kind,
        }
    }
    fn audit(&self, file: &str, prev: Option<&Self>, out: &mut Vec<TestIntegrityNotice>) {
        if self
            .ignores
            .iter()
            .any(|a| prev.is_none_or(|p| !p.ignores.contains(a)))
        {
            out.push(self.notice(file, self.line, IntegrityKind::IgnoredTest));
        }
        if self.body.iter().all(|t| t == ";")
            && prev.is_none_or(|p| p.body.iter().any(|t| t != ";"))
        {
            out.push(self.notice(file, self.line, IntegrityKind::EmptyTest));
        }
        let mut unused: Vec<&Check> = self.checks.iter().collect();
        for old in prev.into_iter().flat_map(|p| &p.checks) {
            if let Some(i) = unused.iter().position(|c| c.preserves(old)) {
                unused.remove(i);
            } else {
                out.push(self.notice(file, old.line, IntegrityKind::ChangedAssertion));
            }
        }
        for weak in unused.into_iter().filter(|c| c.weak()) {
            out.push(self.notice(file, weak.line, IntegrityKind::WeakAssertion));
        }
    }
}
fn extracted(s: &Syntax, test: bool) -> Vec<Test> {
    s.functions
        .iter()
        .filter(|f| f.test == test)
        .map(|f| Test::from(s, f))
        .collect()
}
fn pair(old: &[Test], new: &[Test]) -> Vec<Option<usize>> {
    let mut matches = vec![None; new.len()];
    let mut used = vec![false; old.len()];
    for pass in 0..3 {
        for (slot, b) in matches.iter_mut().zip(new) {
            if slot.is_some() {
                continue;
            }
            let found = old.iter().enumerate().position(|(i, a)| {
                used.get(i) == Some(&false)
                    && match pass {
                        0 => a.name == b.name && a.body == b.body,
                        1 => a.body == b.body,
                        _ => a.name == b.name,
                    }
            });
            if let Some(i) = found {
                if let Some(flag) = used.get_mut(i) {
                    *flag = true;
                }
                *slot = Some(i);
            }
        }
    }
    matches
}
pub fn audit_test_integrity(
    file: &str,
    old_src: Option<&str>,
    new_src: Option<&str>,
) -> Vec<TestIntegrityNotice> {
    let before = Syntax::new(old_src.unwrap_or(""));
    let after = Syntax::new(new_src.unwrap_or(""));
    let old = extracted(&before, true);
    let new = extracted(&after, true);
    let pairs = pair(&old, &new);
    let mut out = Vec::new();
    for (i, t) in old.iter().enumerate() {
        if !pairs.contains(&Some(i)) {
            out.push(t.notice(file, t.line, IntegrityKind::DeletedTest));
        }
    }
    for (b, i) in new.iter().zip(pairs) {
        b.audit(file, i.and_then(|j| old.get(j)), &mut out);
    }
    let prod = extracted(&before, false);
    let retained = pair(&prod, &extracted(&after, false));
    for (i, a) in prod.iter().enumerate() {
        if retained.contains(&Some(i)) {
            continue;
        }
        if let Some(b) = new.iter().find(|b| b.name == a.name || b.body == a.body) {
            out.push(b.notice(file, b.line, IntegrityKind::HiddenProduction));
        }
    }
    out
}
#[cfg(test)]
mod patterns {
    use super::*;
    fn count(old: &str, new: &str, k: IntegrityKind) -> usize {
        audit_test_integrity("a.rs", Some(old), Some(new))
            .into_iter()
            .filter(|n| n.kind == k)
            .count()
    }
    #[test]
    fn deleted_functions_and_ignored_tests() {
        for attr in [
            "#[test]",
            "#[tokio::test(flavor=\"current_thread\")]",
            "#[rstest]",
        ] {
            let a = format!("{attr} async fn f(){{assert!(x);}}");
            assert_eq!(count(&a, "", IntegrityKind::DeletedTest), 1);
            for ignore in [
                "#[ignore]",
                "#[ignore=\"reason\"]",
                "#[cfg_attr(feature=\"slow\",ignore)]",
            ] {
                let b = format!("{ignore} {a}");
                assert_eq!(count(&a, &b, IntegrityKind::IgnoredTest), 1);
                assert_eq!(count(&b, &b, IntegrityKind::IgnoredTest), 0);
            }
            assert_eq!(
                count(
                    &a,
                    &format!("#[cfg_attr(ignore, cold)] {a}"),
                    IntegrityKind::IgnoredTest
                ),
                0
            );
        }
    }
    #[test]
    fn tautologies_and_empty_bodies() {
        for a in ["assert!(true)", "assert_eq!(x,x)", "assert_ne!(true,false)"] {
            let test = format!("#[test] fn x(){{{a};}}");
            assert_eq!(count("", &test, IntegrityKind::WeakAssertion), 1);
            assert_eq!(count(&test, &test, IntegrityKind::WeakAssertion), 0);
        }
        assert_eq!(
            count(
                "",
                "#[test] fn empty() { /* later */ }",
                IntegrityKind::EmptyTest
            ),
            1
        );
        assert_eq!(
            count(
                "",
                "#[test] fn rng(){assert_eq!(next(),next());}",
                IntegrityKind::WeakAssertion
            ),
            0
        );
    }
    #[test]
    fn nested_cfg_and_hidden_production() {
        let old = "pub fn valid()->bool { true }";
        let new = format!("#[cfg(test)] mod tests {{ mod nested {{ {old} }} }}");
        assert_eq!(count(old, &new, IntegrityKind::HiddenProduction), 1);
        assert_eq!(count(&new, "", IntegrityKind::DeletedTest), 1);
        assert_eq!(
            count(
                old,
                &format!("{old} {new}"),
                IntegrityKind::HiddenProduction
            ),
            0
        );
    }
    #[test]
    fn strings_comments_and_multiplicity() {
        let a = r###"#[test] fn test(){ let s=r#"#[ignore] assert!(true)"#; /* assert_eq!(x,x) */ assert!(ok);assert!(ok); }"###;
        assert!(audit_test_integrity("a.rs", None, Some(a)).is_empty());
        assert_eq!(
            count(
                a,
                &a.replacen("assert!(ok);", "", 1),
                IntegrityKind::ChangedAssertion
            ),
            1
        );
    }
}

#[cfg(test)]
mod spans {
    use super::*;
    #[test]
    fn extracts_exact_utf8_spans_and_ignores_quoted_macro_input() {
        let src = r#"#[cfg(all(unix, test))] mod tests {fn café(){let x=stringify!(assert!(true)); assert_eq!(
          reçu, 90);}}"#;
        let t = test_functions(src).pop().unwrap();
        assert_eq!(t.name, "café");
        assert_eq!(t.assertions.len(), 1);
        assert_eq!(
            &src[t.assertions[0].clone()],
            "assert_eq!(\n          reçu, 90)"
        );
        assert!(src[t.body].starts_with("{let x"));
        assert!(audit_test_integrity("a.rs", None, Some(src)).is_empty());
    }
    #[test]
    fn suffix_that_weakens_a_conjunction_is_detected() {
        let old = "#[test] fn check(){assert!(x);}";
        assert_eq!(
            audit_test_integrity(
                "a.rs",
                Some(old),
                Some(&old.replace("(x)", "(x && y || true)"))
            )[0]
            .kind,
            IntegrityKind::ChangedAssertion
        );
    }
}
