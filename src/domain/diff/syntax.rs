//! Balanced Rust token trees for snapshot and mutation analysis.
use super::super::lexer::lex;
use std::ops::Range;

#[derive(Debug)]
pub(crate) struct Word {
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub line: usize,
}
pub(crate) fn words(src: &str) -> Vec<Word> {
    lex(src)
        .into_iter()
        .filter_map(|t| {
            Some(Word {
                text: src.get(t.start..t.end)?.to_owned(),
                start: t.start,
                end: t.end,
                line: t.line,
            })
        })
        .collect()
}
#[derive(Debug)]
pub(crate) struct Function {
    pub name: String,
    pub test: bool,
    pub harness_test: bool,
    pub start: usize,
    pub ignores: Vec<Vec<String>>,
    pub body: Range<usize>,
    pub line: usize,
}
pub(crate) struct Syntax {
    pub tokens: Vec<Word>,
    mates: Vec<Option<usize>>,
    pub excluded: Vec<bool>,
    pub functions: Vec<Function>,
    pub test_items: Vec<Range<usize>>,
    pub modules: Vec<(String, Range<usize>)>,
    pub test_crate: bool,
}
fn delimiters(tokens: &[Word]) -> Vec<Option<usize>> {
    let mut mates = vec![None; tokens.len()];
    let mut stack = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        match t.text.as_str() {
            "(" | "[" | "{" => stack.push((i, t.text.as_str())),
            ")" | "]" | "}" => {
                if let Some((j, open)) = stack.pop() {
                    if matches!((open, t.text.as_str()), ("(", ")") | ("[", "]") | ("{", "}")) {
                        if let Some(slot) = mates.get_mut(i) {
                            *slot = Some(j);
                        }
                        if let Some(slot) = mates.get_mut(j) {
                            *slot = Some(i);
                        }
                    } else {
                        stack.clear();
                    }
                }
            }
            _ => {}
        }
    }
    mates
}
#[derive(Default)]
struct Attributes {
    test: bool,
    harness_test: bool,
    ignores: Vec<Vec<String>>,
    first_attr: Option<usize>,
}
fn requires_test(tokens: &[&str]) -> bool {
    match tokens {
        ["test"] => true,
        ["all", "(", terms @ .., ")"] => {
            let mut nesting = 0usize;
            terms
                .split(|t| match *t {
                    "(" => {
                        nesting += 1;
                        false
                    }
                    ")" => {
                        nesting = nesting.saturating_sub(1);
                        false
                    }
                    "," => nesting == 0,
                    _ => false,
                })
                .any(requires_test)
        }
        _ => false,
    }
}
impl Syntax {
    pub fn new(src: &str) -> Self {
        let tokens = words(src);
        let mates = delimiters(&tokens);
        let excluded = vec![false; tokens.len()];
        let mut s = Self {
            tokens,
            mates,
            excluded,
            functions: Vec::new(),
            test_items: Vec::new(),
            modules: Vec::new(),
            test_crate: false,
        };
        s.items();
        s
    }
    pub fn text(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |t| t.text.as_str())
    }
    pub fn mate(&self, i: usize) -> Option<usize> {
        self.mates.get(i).copied().flatten()
    }
    fn exclude(&mut self, r: Range<usize>) {
        if let Some(bits) = self.excluded.get_mut(r) {
            bits.fill(true);
        }
    }
    pub fn spell(&self, r: Range<usize>) -> Vec<String> {
        self.tokens
            .get(r)
            .unwrap_or_default()
            .iter()
            .map(|t| t.text.clone())
            .collect()
    }
    pub fn body_open(&self, mut i: usize) -> Option<usize> {
        while i < self.tokens.len() {
            match self.text(i) {
                "{" => return Some(i),
                ";" | "}" => return None,
                "(" | "[" => i = self.mate(i)?,
                _ => {}
            }
            i += 1;
        }
        None
    }
    fn attr(&mut self, i: usize, attrs: &mut Attributes) -> Option<usize> {
        let inner = self.text(i + 1) == "!";
        let bracket = i + 1 + usize::from(inner);
        if self.text(bracket) != "[" {
            return None;
        }
        let end = self.mate(bracket)?;
        attrs.first_attr.get_or_insert(i);
        let attr = self.spell(bracket + 1..end);
        let strs: Vec<_> = attr.iter().map(String::as_str).collect();
        match strs.as_slice() {
            ["test"] | ["tokio" | "async_std" | "actix_rt", ":", ":", "test", ..] | ["rstest", ..] => {
                attrs.harness_test = true;
                attrs.test = true
            }
            ["cfg", "(", predicate @ .., ")"] if requires_test(predicate) => attrs.test = true,
            ["ignore", ..] => attrs.ignores.push(attr),
            ["cfg_attr", "(", ..] if self.cfg_attr_ignores(bracket + 3, end) => attrs.ignores.push(attr),
            _ => {}
        }
        self.exclude(i..end + 1);
        if inner && attrs.test {
            let scope_end = (0..i)
                .rev()
                .find(|j| self.text(*j) == "{" && self.mate(*j).is_some_and(|k| k > i))
                .and_then(|j| self.mate(j))
                .unwrap_or(self.tokens.len());
            self.test_crate |= scope_end == self.tokens.len();
            self.exclude(i..scope_end);
        }
        if inner {
            *attrs = Attributes::default();
        }
        Some(end + 1)
    }
    fn cfg_attr_ignores(&self, mut i: usize, end: usize) -> bool {
        while i < end {
            if self.text(i) == "," && self.text(i + 1) == "ignore" {
                return true;
            }
            if let Some(close) = self.mate(i).filter(|k| *k > i) {
                i = close;
            }
            i += 1;
        }
        false
    }
    fn items(&mut self) {
        let mut i = 0;
        let mut attrs = Attributes::default();
        while i < self.tokens.len() {
            if self.text(i) == "#" {
                if let Some(next) = self.attr(i, &mut attrs) {
                    i = next;
                    continue;
                }
            }
            if self.text(i) == "!" {
                let open = if i > 0 && self.text(i - 1) == "macro_rules" {
                    i + 2
                } else {
                    i + 1
                };
                if let Some(end) = self.mate(open).filter(|end| *end > open) {
                    self.exclude(i..end + 1);
                    i = end + 1;
                    continue;
                }
            }
            if matches!(self.text(i), "mod" | "fn") {
                self.item(i, &mut attrs);
            } else if !matches!(
                self.text(i),
                "pub"
                    | "async"
                    | "unsafe"
                    | "const"
                    | "extern"
                    | "default"
                    | "crate"
                    | "super"
                    | "self"
                    | "("
                    | ")"
                    | "in"
                    | ":"
            ) {
                if attrs.test {
                    if self.text(i) == "use" && !self.functions.iter().any(|f| f.body.contains(&i)) {
                        if let Some(end) = (i..self.tokens.len()).find(|j| self.text(*j) == ";") {
                            self.record_test_item(attrs.first_attr.unwrap_or(i), end + 1);
                        }
                    }
                    let mut j = i;
                    while j < self.tokens.len() && !matches!(self.text(j), ";" | "}") {
                        if let Some(end) = self.mate(j).filter(|k| *k > j) {
                            if self.text(j) == "{" {
                                j = end + 1;
                                break;
                            }
                            j = end;
                        }
                        j += 1;
                    }
                    if self.text(i) != "use" && !self.functions.iter().any(|f| f.body.contains(&i)) {
                        let end = j + usize::from(self.text(j) == ";");
                        self.record_test_item(attrs.first_attr.unwrap_or(i), end);
                    }
                    self.exclude(i..j);
                }
                attrs = Attributes::default();
            }
            i += 1;
        }
    }
    fn record_test_item(&mut self, start: usize, end: usize) {
        if !self.test_items.last().is_some_and(|r| r.contains(&start)) {
            self.test_items.push(start..end);
        }
    }
    fn item(&mut self, i: usize, attrs: &mut Attributes) {
        let attached = std::mem::take(attrs);
        if attached.test && self.text(i) == "mod" && self.text(i + 2) == ";" {
            self.record_test_item(attached.first_attr.unwrap_or(i), i + 3);
            return;
        }
        let Some(open) = self.body_open(i + 2) else {
            return;
        };
        let Some(end) = self.mate(open) else { return };
        let test = attached.test || self.excluded.get(i) == Some(&true);
        if test {
            if attached.test {
                self.record_test_item(attached.first_attr.unwrap_or(i), end + 1);
            }
            self.exclude(i..end + 1);
        }
        if self.text(i) == "mod" {
            self.modules.push((self.text(i + 1).to_owned(), open..end));
        }
        let Some(token) = self.tokens.get(i) else {
            return;
        };
        if self.text(i) == "fn" && self.text(i + 1) != "(" {
            let line = token.line;
            self.exclude(i..open + 1);
            self.functions.push(Function {
                name: self.text(i + 1).to_owned(),
                line,
                start: attached.first_attr.unwrap_or(i),
                harness_test: attached.harness_test,
                test,
                ignores: attached.ignores,
                body: open + 1..end,
            });
        }
    }
}
