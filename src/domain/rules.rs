//! Собственные правила: то, чего нет в clippy.
//! Работают по токенам одного файла, тестовый код пропускают.

use super::lexer::{lex, Token};
use super::report::{Finding, Principle};

pub struct Options {
    /// Имена каталогов (или модулей), код в которых обязан быть чистым.
    pub pure_names: Vec<String>,
    /// Сколько адаптеров допустимо в одной цепочке.
    pub chain_limit: usize,
}

/// Срабатывание правила до привязки к файлу и учёта исключений.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    line: usize,
    rule: &'static str,
    principle: Principle,
    hint: String,
}

/// Комментарий `// fplint: allow(правило): причина` на строке нарушения или строкой выше.
struct Allow {
    line: usize,
    rule: String,
    has_reason: bool,
}

const ALLOW_MARK: &str = "fplint: allow(";

const ADAPTERS: &[&str] = &[
    "map", "filter", "filter_map", "flat_map", "flatten", "fold", "scan", "zip", "chain",
    "enumerate", "skip", "take", "skip_while", "take_while", "map_while", "rev", "inspect",
    "step_by", "cloned", "copied", "peekable", "and_then", "or_else", "map_err", "map_or",
    "map_or_else", "ok_or_else", "unwrap_or_else", "then",
];

const IO_STD_MODULES: &[&str] = &["fs", "net", "env", "process"];
const IO_CRATES: &[&str] = &[
    "tokio", "reqwest", "hyper", "ureq", "sqlx", "rusqlite", "diesel", "rand", "getrandom",
];
const CLOCKS: &[&str] = &["SystemTime", "Instant", "Utc", "Local", "OffsetDateTime"];
const PRINT_MACROS: &[&str] = &["println", "eprintln", "print", "eprint"];

pub fn check(path: &str, src: &str, options: &Options) -> Vec<Finding> {
    let tokens = without_test_code(lex(src));
    let allows = allow_directives(src);

    let mut hits: Vec<Hit> = Vec::new();
    hits.extend(struct_lifetimes(&tokens));
    hits.extend(long_chains(&tokens, options.chain_limit));
    hits.extend(serde_bypass(&tokens));
    if is_pure_path(path, &options.pure_names) {
        hits.extend(pure_io(&tokens));
    }
    hits.extend(allows.iter().filter(|allow| !allow.has_reason).map(|allow| Hit {
        line: allow.line,
        rule: "allow",
        principle: Principle::Exception,
        hint: "исключение без причины → допиши причину после `)`".to_string(),
    }));
    hits.sort();
    hits.dedup();

    hits.into_iter()
        .filter(|hit| !is_allowed(hit, &allows))
        .map(|hit| Finding {
            file: path.to_string(),
            line: hit.line,
            principle: hit.principle,
            rule: hit.rule.to_string(),
            hint: hit.hint,
        })
        .collect()
}

fn is_allowed(hit: &Hit, allows: &[Allow]) -> bool {
    allows.iter().any(|allow| {
        let covers_line = allow.line == hit.line || allow.line + 1 == hit.line;
        allow.has_reason && allow.rule == hit.rule && covers_line
    })
}

fn allow_directives(src: &str) -> Vec<Allow> {
    let mut allows: Vec<Allow> = Vec::new();
    for (index, text) in src.lines().enumerate() {
        let Some(mark) = text.find(ALLOW_MARK) else {
            continue;
        };
        let after_mark = text.get(mark + ALLOW_MARK.len()..).unwrap_or("");
        let Some((rule, tail)) = after_mark.split_once(')') else {
            continue;
        };
        let reason = tail.trim_start_matches([':', ' ', '-', '—']).trim();
        allows.push(Allow {
            line: index + 1,
            rule: rule.trim().to_string(),
            has_reason: !reason.is_empty(),
        });
    }
    allows
}

/// Каталог `domain/` и модуль `domain.rs` считаются чистыми, если `domain` есть в настройках.
pub fn is_pure_path(path: &str, pure_names: &[String]) -> bool {
    path.split(['/', '\\']).any(|part| {
        let module = part.strip_suffix(".rs").unwrap_or(part);
        pure_names.iter().any(|name| name == module)
    })
}

// ---------- общие помощники по токенам ----------

fn is_path_sep(tokens: &[Token], at: usize) -> bool {
    let colon = |index: usize| tokens.get(index).is_some_and(|t| t.is_punct(':'));
    colon(at) && colon(at + 1)
}

/// Индекс скобки, закрывающей ту, что стоит на позиции `open`. Для `<` стрелка `->` не считается.
fn matching_close(tokens: &[Token], open: usize) -> usize {
    let (opening, closing) = match tokens.get(open).and_then(Token::punct) {
        Some('(') => ('(', ')'),
        Some('[') => ('[', ']'),
        Some('{') => ('{', '}'),
        Some('<') => ('<', '>'),
        Some(_) | None => return open,
    };
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        let is_arrow = closing == '>' && index > 0 && tokens.get(index - 1).is_some_and(|t| t.is_punct('-'));
        if token.is_punct(opening) {
            depth += 1;
        } else if token.is_punct(closing) && !is_arrow {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return index;
            }
        }
    }
    tokens.len().saturating_sub(1)
}

/// Длина атрибута `#[cfg(test)]` или `#[test]` в токенах, если он начинается на позиции `at`.
fn test_attr_len(tokens: &[Token], at: usize) -> Option<usize> {
    let punct = |offset: usize, ch: char| tokens.get(at + offset).is_some_and(|t| t.is_punct(ch));
    let ident = |offset: usize, name: &str| tokens.get(at + offset).is_some_and(|t| t.is_ident(name));
    if !(punct(0, '#') && punct(1, '[')) {
        return None;
    }
    if ident(2, "test") && punct(3, ']') {
        Some(4)
    } else if ident(2, "cfg") && punct(3, '(') && ident(4, "test") && punct(5, ')') && punct(6, ']') {
        Some(7)
    } else {
        None
    }
}

/// Убирает элементы под `#[cfg(test)]` и `#[test]`: к тестам правила не применяются.
fn without_test_code(tokens: Vec<Token>) -> Vec<Token> {
    let mut kept: Vec<Token> = Vec::new();
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        match test_attr_len(&tokens, at) {
            Some(attr_len) => at = item_end(&tokens, at + attr_len),
            None => {
                kept.push(token.clone());
                at += 1;
            }
        }
    }
    kept
}

/// Позиция после элемента, начинающегося на `from`: после его блока `{…}` либо после `;`.
fn item_end(tokens: &[Token], from: usize) -> usize {
    for (index, token) in tokens.iter().enumerate().skip(from) {
        if token.is_punct('{') {
            return matching_close(tokens, index) + 1;
        }
        if token.is_punct(';') {
            return index + 1;
        }
    }
    tokens.len()
}

// ---------- P5: структура хранит заимствование ----------

fn struct_lifetimes(tokens: &[Token]) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let is_type_item = token.is_ident("struct") || token.is_ident("enum");
        let has_generics = tokens.get(index + 2).is_some_and(|t| t.is_punct('<'));
        if !(is_type_item && has_generics) {
            continue;
        }
        let close = matching_close(tokens, index + 2);
        let generics = tokens.get(index + 2..close).unwrap_or(&[]);
        if generics.iter().any(Token::is_lifetime) {
            hits.push(Hit {
                line: token.line,
                rule: "struct-lifetime",
                principle: Principle::P5,
                hint: "тип хранит заимствование → храни значение во владении (`String`, а не `&str`)".to_string(),
            });
        }
    }
    hits
}

// ---------- P7: длинная цепочка адаптеров ----------

/// Вызов метода `.name(` или `.name::<T>(` на позиции `at`: имя и индекс открывающей скобки.
fn method_call_at(tokens: &[Token], at: usize) -> Option<(&str, usize)> {
    if !tokens.get(at)?.is_punct('.') {
        return None;
    }
    let name = tokens.get(at + 1)?.ident()?;
    let has_turbofish = is_path_sep(tokens, at + 2) && tokens.get(at + 4).is_some_and(|t| t.is_punct('<'));
    let paren = if has_turbofish { matching_close(tokens, at + 4) + 1 } else { at + 2 };
    tokens.get(paren)?.is_punct('(').then_some((name, paren))
}

/// Счётчик адаптеров ведётся отдельно для каждого уровня вложенности скобок.
fn long_chains(tokens: &[Token], limit: usize) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut counts: Vec<usize> = vec![0];
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        if let Some((name, paren)) = method_call_at(tokens, at) {
            let count = counts.last_mut();
            if let (Some(count), true) = (count, ADAPTERS.contains(&name)) {
                *count += 1;
                if *count == limit + 1 {
                    hits.push(Hit {
                        line: token.line,
                        rule: "long-chain",
                        principle: Principle::P7,
                        hint: format!("в цепочке больше {limit} адаптеров → именованные стадии или `for`"),
                    });
                }
            }
            at = paren;
            continue;
        }
        match token.punct() {
            Some('(' | '[' | '{') => counts.push(0),
            Some(')' | ']') => close_level(&mut counts, false),
            Some('}') => close_level(&mut counts, true),
            Some('.' | '?') | None => {}
            Some(_) => reset_top(&mut counts),
        }
        at += 1;
    }
    hits
}

fn reset_top(counts: &mut [usize]) {
    if let Some(count) = counts.last_mut() {
        *count = 0;
    }
}

/// После `}` цепочка считается законченной: блок завершает оператор.
fn close_level(counts: &mut Vec<usize>, ends_chain: bool) {
    if counts.len() > 1 {
        counts.pop();
    }
    if ends_chain {
        reset_top(counts);
    }
}

// ---------- P3: десериализация в обход проверяющего конструктора ----------

fn serde_bypass(tokens: &[Token]) -> Vec<Hit> {
    let checked = try_from_targets(tokens);
    derived_without_try_from(tokens)
        .into_iter()
        .filter(|(name, _)| checked.contains(name))
        .map(|(name, line)| Hit {
            line,
            rule: "serde-bypass",
            principle: Principle::P3,
            hint: format!("`Deserialize` создаёт `{name}` в обход `TryFrom` → `#[serde(try_from = \"…\")]`"),
        })
        .collect()
}

/// Имена типов, для которых в файле есть `impl TryFrom<…> for Имя`.
fn try_from_targets(tokens: &[Token]) -> Vec<&str> {
    let mut targets: Vec<&str> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let has_generics = tokens.get(index + 1).is_some_and(|t| t.is_punct('<'));
        if !(token.is_ident("TryFrom") && has_generics) {
            continue;
        }
        let after = matching_close(tokens, index + 1) + 1;
        if !tokens.get(after).is_some_and(|t| t.is_ident("for")) {
            continue;
        }
        let path = tokens.iter().skip(after + 1).take_while(|t| t.ident().is_some() || t.is_punct(':'));
        if let Some(name) = path.filter_map(Token::ident).last() {
            targets.push(name);
        }
    }
    targets
}

/// Структуры с `derive(Deserialize)` без `#[serde(try_from = …)]`: имя и строка.
fn derived_without_try_from(tokens: &[Token]) -> Vec<(&str, usize)> {
    let mut found: Vec<(&str, usize)> = Vec::new();
    let mut attrs: Vec<&[Token]> = Vec::new();
    let mut at = 0;
    while let Some(token) = tokens.get(at) {
        let opens_attr = token.is_punct('#') && tokens.get(at + 1).is_some_and(|t| t.is_punct('['));
        if opens_attr {
            let close = matching_close(tokens, at + 1);
            attrs.push(tokens.get(at + 2..close).unwrap_or(&[]));
            at = close + 1;
            continue;
        }
        if token.is_ident("struct") {
            let derives = attr_mentions(&attrs, "derive", "Deserialize");
            let converts = attr_mentions(&attrs, "serde", "try_from");
            if let (Some(name), true, false) = (tokens.get(at + 1).and_then(Token::ident), derives, converts) {
                found.push((name, token.line));
            }
        }
        // Атрибуты относятся к ближайшему элементу: за его пределами они сбрасываются.
        if matches!(token.punct(), Some(';' | '{' | '}' | ',')) {
            attrs.clear();
        }
        at += 1;
    }
    found
}

fn attr_mentions(attrs: &[&[Token]], attr_name: &str, word: &str) -> bool {
    attrs.iter().any(|attr| {
        let is_named = attr.first().is_some_and(|t| t.is_ident(attr_name));
        is_named && attr.iter().any(|t| t.is_ident(word))
    })
}

// ---------- P6: ввод-вывод в чистом коде ----------

fn pure_io(tokens: &[Token]) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let Some(name) = token.ident() else {
            continue;
        };
        for effect in effects_at(tokens, index, name) {
            hits.push(Hit {
                line: token.line,
                rule: "pure-io",
                principle: Principle::P6,
                hint: format!("`{effect}` в чистом коде → получи данные аргументом, эффект исполни в вызывающем коде"),
            });
        }
    }
    hits
}

/// Эффекты, на которые указывает идентификатор `name` на позиции `at`.
fn effects_at(tokens: &[Token], at: usize, name: &str) -> Vec<String> {
    let next_ident = |offset: usize| tokens.get(at + offset).and_then(Token::ident);
    let followed_by_path = is_path_sep(tokens, at + 1);
    let is_path_root = at == 0 || !tokens.get(at - 1).is_some_and(|t| t.is_punct(':') || t.is_punct('.'));

    if name == "std" && followed_by_path {
        return std_effects(tokens, at + 3);
    }
    if IO_CRATES.contains(&name) && followed_by_path && is_path_root {
        return vec![name.to_string()];
    }
    if CLOCKS.contains(&name) && followed_by_path && next_ident(3).is_some_and(|m| m.starts_with("now")) {
        return vec![format!("{name}::now")];
    }
    if PRINT_MACROS.contains(&name) && tokens.get(at + 1).is_some_and(|t| t.is_punct('!')) {
        return vec![format!("{name}!")];
    }
    Vec::new()
}

/// `at` — позиция после `std::`: либо имя модуля, либо группа `{fs, env}`.
fn std_effects(tokens: &[Token], at: usize) -> Vec<String> {
    let Some(first) = tokens.get(at) else {
        return Vec::new();
    };
    if let Some(module) = first.ident() {
        let is_io = IO_STD_MODULES.contains(&module);
        return if is_io { vec![format!("std::{module}")] } else { Vec::new() };
    }
    if !first.is_punct('{') {
        return Vec::new();
    }
    let close = matching_close(tokens, at);
    let group = tokens.get(at..close).unwrap_or(&[]);
    // Имя модуля в группе стоит сразу после `{` или запятой.
    group
        .windows(2)
        .filter(|pair| pair.first().is_some_and(|t| t.is_punct('{') || t.is_punct(',')))
        .filter_map(|pair| pair.get(1).and_then(Token::ident))
        .filter(|module| IO_STD_MODULES.contains(module))
        .map(|module| format!("std::{module}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options { pure_names: vec!["domain".to_string()], chain_limit: 4 }
    }

    fn rules(path: &str, src: &str) -> Vec<(usize, String)> {
        check(path, src, &options()).into_iter().map(|f| (f.line, f.rule)).collect()
    }

    #[test]
    fn struct_with_lifetime_is_flagged_and_owned_is_not() {
        let src = "struct View<'a> { text: &'a str }\nstruct Owned<T> { text: T }\nfn f<'a>(x: &'a str) {}";
        assert_eq!(rules("src/a.rs", src), vec![(1, "struct-lifetime".to_string())]);
    }

    #[test]
    fn allow_with_reason_suppresses_and_without_reason_is_reported() {
        let ok = "// fplint: allow(struct-lifetime): разбор без копирования, измерено\nstruct View<'a> { text: &'a str }";
        assert_eq!(rules("src/a.rs", ok), vec![]);
        let bad = "// fplint: allow(struct-lifetime)\nstruct View<'a> { text: &'a str }";
        assert_eq!(rules("src/a.rs", bad), vec![(1, "allow".to_string()), (2, "struct-lifetime".to_string())]);
    }

    #[test]
    fn five_adapters_are_a_long_chain_and_four_are_not() {
        let four = "fn f(v: Vec<u8>) -> Vec<u8> { v.iter().map(a).filter(b).map(c).take(3).collect() }";
        assert_eq!(rules("src/a.rs", four), vec![]);
        let five = "fn f(v: Vec<u8>) -> Vec<u8> {\n v.iter().map(a).filter(b).map(c).take(3)\n .rev().collect::<Vec<u8>>() }";
        assert_eq!(rules("src/a.rs", five), vec![(3, "long-chain".to_string())]);
    }

    #[test]
    fn separate_statements_and_nested_closures_do_not_add_up() {
        let src = "fn f() {\n let a = x.iter().map(p).filter(q).collect();\n let b = y.iter().map(|i| i.iter().map(r).filter(s).count()).filter(t).collect();\n}";
        assert_eq!(rules("src/a.rs", src), vec![]);
    }

    #[test]
    fn builder_calls_are_not_adapters() {
        let src = "fn f() { Command::new(x).arg(a).arg(b).arg(c).arg(d).arg(e).env(k, v).spawn(); }";
        assert_eq!(rules("src/a.rs", src), vec![]);
    }

    #[test]
    fn derive_deserialize_next_to_try_from_bypasses_the_check() {
        let bad = "#[derive(Debug, Deserialize)]\npub struct Email(String);\nimpl TryFrom<String> for Email { type Error = E; }";
        assert_eq!(rules("src/a.rs", bad), vec![(2, "serde-bypass".to_string())]);
        let good = "#[derive(Deserialize)]\n#[serde(try_from = \"String\")]\npub struct Email(String);\nimpl TryFrom<String> for Email {}";
        assert_eq!(rules("src/a.rs", good), vec![]);
        let plain = "#[derive(Deserialize)]\npub struct Dto { a: u8 }";
        assert_eq!(rules("src/a.rs", plain), vec![]);
    }

    #[test]
    fn field_attribute_does_not_leak_to_the_next_struct() {
        let src = "struct A {\n #[serde(try_from = \"X\")]\n f: F,\n}\n#[derive(Deserialize)]\nstruct B(String);\nimpl TryFrom<String> for B {}";
        assert_eq!(rules("src/a.rs", src), vec![(6, "serde-bypass".to_string())]);
    }

    #[test]
    fn io_is_flagged_only_in_pure_paths() {
        let src = "use std::{collections::HashMap, fs, env};\nfn f() { let t = SystemTime::now(); println!(\"x\"); tokio::spawn(g); }";
        let expected = vec![(1, "pure-io".to_string()), (2, "pure-io".to_string())];
        let lines: Vec<(usize, String)> = rules("src/domain/price.rs", src);
        assert_eq!(lines.iter().filter(|hit| hit.0 == 1).count(), 2);
        assert_eq!(lines.iter().filter(|hit| hit.0 == 2).count(), 3);
        assert!(expected.iter().all(|hit| lines.contains(hit)));
        assert_eq!(rules("src/shell/io.rs", src), vec![]);
        assert_eq!(rules("src/domain.rs", "fn f() { std::fs::read(p); }"), vec![(1, "pure-io".to_string())]);
    }

    #[test]
    fn pure_code_may_name_time_types_and_use_other_std_modules() {
        let src = "use std::time::{Duration, SystemTime};\nuse std::collections::BTreeMap;\nfn f(now: SystemTime, s: &str) -> usize { s.rand::<u8>(); format!(\"{now:?}\").len() }";
        assert_eq!(rules("src/domain/a.rs", src), vec![]);
    }

    #[test]
    fn test_code_is_skipped() {
        let src = "fn f() {}\n#[cfg(test)]\nmod tests {\n struct V<'a>(&'a str);\n #[test]\n fn t() { std::fs::read(p); }\n}\n#[test]\nfn top() { println!(\"x\"); }\nstruct W<'a>(&'a str);";
        assert_eq!(rules("src/domain/a.rs", src), vec![(10, "struct-lifetime".to_string())]);
    }
}
