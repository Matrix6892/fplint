//! A file outline owns source spans and facts used by both oracle commands.
//! The packet renderer admits complete fields only, including JSON framing.
use super::{
    args::Format,
    config::PureConfig,
    diff::syntax::Syntax,
    graph::render::ContextGraphInfo,
    json, rules,
    seal::{self, SealManifest},
};

struct Item {
    kind: String,
    name: String,
    signature: String,
    line: usize,
    last: usize,
    sealed: bool,
    open: bool,
    variants: Vec<String>,
    span: std::ops::Range<usize>,
    module: Vec<String>,
}

pub struct Outline {
    file: String,
    pure: bool,
    items: Vec<Item>,
    obligations: Vec<String>,
}

// Borrow spelling directly from source. Mapping needs delimiter pairs and module
// ranges, while the heavier test/attribute index is only needed by context.
// fplint: allow(struct-lifetime): this private index borrows its source only while building the owning outline.
struct Source<'a> {
    src: &'a str,
    tokens: Vec<super::lexer::Token>,
    mates: Vec<Option<usize>>,
    modules: Vec<(String, std::ops::Range<usize>)>,
}

impl<'a> Source<'a> {
    fn new(src: &'a str) -> Self {
        let tokens = super::lexer::lex(src);
        let mut mates = vec![None; tokens.len()];
        let mut stack = Vec::new();
        let mut modules = Vec::new();
        for (i, t) in tokens.iter().enumerate() {
            match t.punct() {
                Some(ch @ ('(' | '[' | '{')) => stack.push((i, ch)),
                Some(ch @ (')' | ']' | '}')) => {
                    if let Some((open, first)) = stack.pop() {
                        if matches!((first, ch), ('(', ')') | ('[', ']') | ('{', '}')) {
                            mates[i] = Some(open);
                            mates[open] = Some(i);
                            if first == '{' && open >= 2 && tokens[open - 2].is_ident("mod") {
                                if let Some(name) = tokens[open - 1].ident() {
                                    modules.push((name.to_owned(), open..i));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Self {
            src,
            tokens,
            mates,
            modules,
        }
    }
    fn text(&self, i: usize) -> &str {
        self.tokens
            .get(i)
            .and_then(|t| self.src.get(t.start..t.end))
            .unwrap_or("")
    }
    fn mate(&self, i: usize) -> Option<usize> {
        self.mates.get(i).copied().flatten()
    }
}

fn prefix(s: &Source<'_>, mut i: usize) -> usize {
    while let Some(prev) = i.checked_sub(1) {
        match s.text(prev) {
            "pub" | "async" | "unsafe" | "extern" | "const" | "default" | "auto" => i = prev,
            ")" if s
                .mate(prev)
                .is_some_and(|p| p > 0 && s.text(p - 1) == "pub") =>
            {
                i = s.mate(prev).unwrap_or(i) - 1;
            }
            abi if abi.starts_with('"') && prev > 0 && s.text(prev - 1) == "extern" => i = prev - 1,
            _ => break,
        }
    }
    i
}

fn boundary(s: &Source<'_>, mut i: usize) -> Option<usize> {
    let mut angles = 0usize;
    while i < s.tokens.len() {
        match s.text(i) {
            "{" | ";" if angles == 0 => return Some(i),
            "(" | "[" | "{" => i = s.mate(i)?,
            "<" => angles += 1,
            ">" if s.text(i.saturating_sub(1)) != "-" => angles = angles.saturating_sub(1),
            "}" => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

fn variants(s: &Source<'_>, mut i: usize, end: usize) -> Vec<String> {
    let mut names = Vec::new();
    let mut start = true;
    while i < end {
        match s.text(i) {
            "#" if start => i = s.mate(i + 1).unwrap_or(i),
            "," => start = true,
            "(" | "[" | "{" => i = s.mate(i).unwrap_or(i),
            word if start => {
                names.push(word.to_owned());
                start = false;
            }
            _ => {}
        }
        i += 1;
    }
    names
}

fn item(s: &Source<'_>, src: &str, i: usize, open: &[usize]) -> Option<(Item, usize)> {
    let kind = s.text(i);
    let start = prefix(s, i);
    let name = s.text(i + 1);
    if kind != "impl" && !name.starts_with(|c: char| c == '_' || c.is_alphabetic()) {
        return None;
    }
    let body = boundary(s, i + 1)?;
    let end = s.mate(body).unwrap_or(body);
    let signature = src
        .get(s.tokens.get(start)?.start..s.tokens.get(body - 1)?.end)?
        .trim()
        .to_owned();
    let pos = open.partition_point(|p| *p < body);
    Some((
        Item {
            kind: kind.into(),
            name: name.into(),
            signature,
            line: s.tokens.get(start)?.line,
            last: s.tokens.get(end)?.line,
            sealed: false,
            open: open.get(pos).is_some_and(|p| *p < end),
            variants: if kind == "enum" {
                variants(s, body + 1, end)
            } else {
                Vec::new()
            },
            span: s.tokens.get(i)?.start..s.tokens.get(end)?.end,
            module: s
                .modules
                .iter()
                .filter(|(_, r)| r.contains(&i))
                .map(|(n, _)| n.clone())
                .collect(),
        },
        body,
    ))
}

impl Outline {
    pub fn read(file: &str, src: &str, pure: &PureConfig, manifest: &SealManifest) -> Self {
        let s = Source::new(src);
        let open: Vec<_> = (0..s.tokens.len())
            .filter(|i| matches!(s.text(*i), "todo" | "unimplemented") && s.text(i + 1) == "!")
            .collect();
        let obligations = open
            .iter()
            .map(|i| format!("{}!:{}", s.text(*i), s.tokens[*i].line))
            .collect();
        let mut items = Vec::new();
        let mut i = 0;
        while i < s.tokens.len() {
            match s.text(i) {
                "!" => {
                    let start = i + if i > 0 && s.text(i - 1) == "macro_rules" {
                        2
                    } else {
                        1
                    };
                    i = s.mate(start).filter(|p| *p > start).unwrap_or(i);
                }
                "(" | "[" => i = s.mate(i).unwrap_or(i),
                "fn" | "trait" | "enum" | "struct" | "type" | "impl" => {
                    if let Some((entry, body)) = item(&s, src, i, &open) {
                        items.push(entry);
                        i = body;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if manifest.items.iter().any(|c| c.file == file) {
            for c in seal::extract_contracts(file, src) {
                if manifest.items.iter().any(|m| m.key() == c.key()) {
                    if let Some(entry) = items.iter_mut().find(|e| {
                        e.name == c.name && e.line == c.line && e.signature.starts_with("pub")
                    }) {
                        entry.sealed = true;
                    }
                }
            }
        }
        Self {
            file: file.into(),
            pure: rules::is_pure_path(file, &pure.pure_dirs),
            items,
            obligations,
        }
    }
    fn rows(&self) -> Vec<String> {
        let mut rows = vec![format!(
            "{}{}",
            self.file,
            if self.pure {
                " [PURE-DIR heuristic]"
            } else {
                ""
            }
        )];
        for e in &self.items {
            let sig = e.signature.split_whitespace().collect::<Vec<_>>().join(" ");
            rows.push(format!(
                "{} {}{}{}",
                e.line,
                sig,
                if e.sealed { " [SEALED]" } else { "" },
                if e.open { " [OPEN todo!]" } else { "" }
            ));
        }
        rows
    }
}

pub fn map(files: &[Outline], format: &Format) -> String {
    let rows: Vec<_> = files.iter().flat_map(Outline::rows).collect();
    render(&rows, format)
}

fn render(lines: &[String], format: &Format) -> String {
    match format {
        Format::Compact => lines.join("\n"),
        Format::Json => json::array(lines, |s| json::escape_json_str(s)),
    }
}

#[derive(Debug)]
pub enum PacketError {
    OutsideItem,
    BudgetTooSmall,
}

fn call_follows(s: &Syntax, mut i: usize) -> bool {
    if s.text(i) == ":" && s.text(i + 1) == ":" && s.text(i + 2) == "<" {
        let mut depth = 1usize;
        i += 3;
        while i < s.tokens.len() && depth > 0 {
            match s.text(i) {
                "<" => depth += 1,
                ">" if s.text(i - 1) != "-" => depth -= 1,
                "(" | "[" | "{" => i = s.mate(i).unwrap_or(i),
                _ => {}
            }
            i += 1;
        }
    }
    s.text(i) == "("
}

pub fn packet(
    outline: &Outline,
    line: usize,
    sources: &[(String, String)],
    pure: &PureConfig,
    budget: usize,
    format: &Format,
) -> Result<String, PacketError> {
    packet_with_graph(outline, line, sources, pure, budget, format, None)
}

pub fn packet_with_graph(
    outline: &Outline,
    line: usize,
    sources: &[(String, String)],
    pure: &PureConfig,
    budget: usize,
    format: &Format,
    graph_info: Option<&ContextGraphInfo>,
) -> Result<String, PacketError> {
    let e = outline
        .items
        .iter()
        .rev()
        .find(|e| matches!(e.kind.as_str(), "fn" | "impl") && (e.line..=e.last).contains(&line))
        .ok_or(PacketError::OutsideItem)?;
    let mut fields = vec![format!(
        "{}{}",
        e.signature,
        if e.sealed {
            " [SEALED] (reopen to change signature)"
        } else {
            ""
        }
    )];
    if let Some(info) = graph_info {
        fields.push(info.policy_line.clone());
        fields.extend(info.effect_lines.iter().cloned());
    } else {
        fields.push(if outline.pure {
            format!(
                "policy: path-heuristic (pure_dirs; forbidden_io_crates={})",
                pure.forbidden_io_crates.join(",")
            )
        } else {
            "policy: unconstrained".into()
        });
    }
    let target = sources
        .iter()
        .find(|(file, _)| file == &outline.file)
        .and_then(|(_, src)| src.get(e.span.clone()))
        .ok_or(PacketError::OutsideItem)?;
    let referenced = super::lexer::lex(target);
    for t in &outline.items {
        if matches!(t.kind.as_str(), "enum" | "struct" | "type")
            && t.module == e.module
            && referenced.iter().any(|token| token.is_ident(&t.name))
        {
            fields.push(format!("{} {} {}", t.kind, t.name, t.variants.join("|")));
        }
    }
    for (file, src) in sources {
        if !src.contains(&e.name) || !src.contains("test") {
            continue;
        }
        let s = Syntax::new(src);
        for f in s.functions.iter().filter(|f| f.harness_test) {
            if f.body
                .clone()
                .any(|i| s.text(i) == e.name && call_follows(&s, i + 1))
            {
                fields.push(format!("test {file}:{} {} [name-match]", f.line, f.name));
            }
        }
    }
    fields.extend(outline.obligations.iter().cloned());
    if let Some(info) = graph_info {
        if let Some(callers) = &info.callers_line {
            fields.push(callers.clone());
        }
        if let Some(callees) = &info.callees_line {
            fields.push(callees.clone());
        }
        fields.extend(info.cross_file_types.iter().cloned());
    }
    let limit = budget.min(200) * 4;
    let mut accepted = Vec::new();
    for field in fields {
        accepted.push(field);
        if render(&accepted, format).len() > limit {
            accepted.pop();
        }
    }
    let output = render(&accepted, format);
    if output.len() > limit {
        return Err(PacketError::BudgetTooSmall);
    }
    Ok(output)
}
