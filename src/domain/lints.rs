//! Связь диагностик clippy и rustc с принципами из промпта.

use super::json::{self, Json};
use super::report::{CompileError, Finding, Principle, Warning};

/// Lint, принцип и подсказка «что не так → что сделать».
/// Пустая подсказка означает: взять текст самого clippy (там причина из `clippy.toml`).
const TABLE: &[(&str, Principle, &str)] = &[
    ("clippy::allow_attributes", Principle::Exception, "используй #[expect(..., reason = \"…\")], чтобы заметить устаревшее исключение"),
    ("clippy::indexing_slicing", Principle::P4, "индекс может выйти за границу → используй .get(i)"),
    ("clippy::todo", Principle::P1, "тело не написано → допиши его"),
    ("clippy::unimplemented", Principle::P1, "тело не написано → допиши его"),
    ("clippy::unwrap_used", Principle::P2, "путь ошибки не спроектирован → вариант ошибки и `?`"),
    ("clippy::expect_used", Principle::P2, "путь ошибки не спроектирован → вариант ошибки и `?`; если сбой невозможен — `#[expect(clippy::expect_used, reason = \"почему\")]`"),
    ("clippy::panic", Principle::P2, "паника вместо ошибки → верни `Err`"),
    ("clippy::let_underscore_must_use", Principle::P2, "результат отброшен → обработай его или верни вызывающему"),
    ("clippy::disallowed_methods", Principle::P2, ""),
    ("clippy::wildcard_enum_match_arm", Principle::P3, "`_` скрывает варианты → перечисли их"),
    ("clippy::struct_excessive_bools", Principle::P3, "набор флагов → enum состояний"),
    ("clippy::fn_params_excessive_bools", Principle::P3, "флаги в аргументах → enum или отдельные функции"),
    ("clippy::as_conversions", Principle::P4, "`as` молча меняет значение → `From` или `TryFrom`"),
    ("unsafe_code", Principle::P5, "`unsafe` → безопасная конструкция; иначе `#[expect(unsafe_code, reason = \"…\")]`"),
    ("clippy::disallowed_types", Principle::P5, ""),
    ("clippy::too_many_lines", Principle::P7, "функция не читается целиком → выдели стадии с собственным контрактом"),
    ("clippy::too_many_arguments", Principle::P7, "слишком много аргументов → собери связанные в доменный тип"),
    ("clippy::needless_late_init", Principle::P7, "переменная заполняется позже → пусть ветви возвращают значение"),
    ("clippy::allow_attributes_without_reason", Principle::Exception, "исключение без причины → добавь `reason = \"…\"`"),
];

/// Аргументы для `cargo clippy -- …`: включают все lint из таблицы.
pub fn clippy_flags() -> Vec<String> {
    TABLE
        .iter()
        .flat_map(|(lint, _, _)| ["-W".to_string(), (*lint).to_string()])
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

/// Диагностика компилятора с основным местом в коде.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub file: String,
    pub line_start: usize,
    pub column_start: usize,
    pub line_end: usize,
    pub column_end: usize,
    pub label: Option<String>,
    pub text: Vec<String>,
    pub is_primary: bool,
    pub suggested_replacement: Option<String>,
    pub suggestion_applicability: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub level: String,
    pub message: String,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub package_id: Option<String>,
    pub spans: Vec<Span>,
    pub children: Vec<Child>,
    pub level: Level,
    pub code: Option<String>,
    pub message: String,
    pub notes: Vec<String>,
    pub file: String,
    pub line: usize,
    pub rendered: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Classified {
    Error(CompileError),
    Finding(Finding),
    Warning(Warning),
}

/// Одна строка вывода `cargo --message-format=json`.
/// `None` — строка не про код: сборочные события, итоги без места в коде, не-JSON.
pub fn parse_cargo_line(line: &str) -> Option<Diagnostic> {
    let event = json::parse(line).ok()?;
    if event.get("reason")?.text()? != "compiler-message" {
        return None;
    }
    let message = event.get("message")?;
    let level = match message.get("level")?.text()? {
        "error" => Level::Error,
        "warning" => Level::Warning,
        _ => return None,
    };
    let spans = read_spans(message);
    let primary = spans.iter().find(|span| span.is_primary);
    if level == Level::Warning && primary.is_none() {
        return None;
    }
    let location = primary.or_else(|| spans.first());
    let file = location
        .map(|s| s.file.clone())
        .unwrap_or_else(|| "<rustc>".into());
    let line = location.map_or(0, |s| s.line_start);
    let children: Vec<_> = items(message, "children")
        .iter()
        .map(|child| Child {
            level: string(child, "level").unwrap_or_default(),
            message: string(child, "message").unwrap_or_default(),
            spans: read_spans(child),
        })
        .collect();
    let notes = children
        .iter()
        .filter(|n| n.level == "note")
        .map(|n| n.message.clone())
        .collect();
    let text_of = |value: Option<&Json>| value.and_then(Json::text).unwrap_or("").to_string();

    Some(Diagnostic {
        package_id: string(&event, "package_id"),
        spans,
        children,
        notes,
        file,
        line,
        level,
        code: message
            .get("code")
            .and_then(|code| code.get("code"))
            .and_then(Json::text)
            .map(str::to_string),
        message: text_of(message.get("message")),
        rendered: text_of(message.get("rendered")),
    })
}

fn items<'a>(obj: &'a Json, key: &str) -> &'a [Json] {
    obj.get(key).map(Json::items).unwrap_or(&[])
}

fn string(obj: &Json, key: &str) -> Option<String> {
    obj.get(key)?.text().map(str::to_owned)
}

fn read_spans(obj: &Json) -> Vec<Span> {
    items(obj, "spans")
        .iter()
        .map(|s| {
            let number = |key| s.get(key).and_then(Json::number).unwrap_or(0);
            Span {
                file: string(s, "file_name").unwrap_or_default(),
                line_start: number("line_start"),
                column_start: number("column_start"),
                line_end: number("line_end"),
                column_end: number("column_end"),
                label: string(s, "label"),
                text: items(s, "text")
                    .iter()
                    .filter_map(|row| string(row, "text"))
                    .collect(),
                is_primary: s.get("is_primary").is_some_and(Json::is_true),
                suggested_replacement: string(s, "suggested_replacement"),
                suggestion_applicability: string(s, "suggestion_applicability"),
            }
        })
        .collect()
}

/// Для `#[non_exhaustive]` перечисления из другого крейта ветвь `_` обязательна:
/// она и есть явная обработка неизвестного варианта. Clippy сообщает о таком случае
/// другим текстом; если текст изменится, диагностика снова станет нарушением.
const REQUIRED_WILDCARD: &str = "wildcard matches known variants";

/// `None` — диагностика по замыслу не является нарушением.
pub fn classify(diagnostic: Diagnostic) -> Option<Classified> {
    let code = diagnostic.code.clone().unwrap_or_default();
    if code == "clippy::wildcard_enum_match_arm"
        && diagnostic.message.starts_with(REQUIRED_WILDCARD)
    {
        return None;
    }
    let known = TABLE.iter().find(|(lint, _, _)| *lint == code);
    let classified = match (known, diagnostic.level) {
        (Some((_, principle, hint)), Level::Error | Level::Warning) => {
            Classified::Finding(Finding {
                file: diagnostic.file,
                line: diagnostic.line,
                principle: *principle,
                rule: short_name(&code).to_string(),
                hint: if hint.is_empty() {
                    own_words(&diagnostic.message, &diagnostic.notes)
                } else {
                    (*hint).to_string()
                },
            })
        }
        (None, Level::Error) if !is_lint_name(&code) => Classified::Error(CompileError {
            file: diagnostic.file,
            line: diagnostic.line,
            rendered: if diagnostic.rendered.is_empty() {
                diagnostic.message.clone()
            } else {
                diagnostic.rendered
            },
            message: diagnostic.message,
        }),
        (None, level @ (Level::Error | Level::Warning)) => Classified::Warning(Warning {
            file: diagnostic.file,
            line: diagnostic.line,
            rule: short_name(&code).to_string(),
            message: diagnostic.message,
            denied: level == Level::Error,
        }),
    };
    Some(classified)
}

/// Ошибки компилятора идут без кода или с кодом вида `E0308`; у lint вместо кода имя.
fn is_lint_name(code: &str) -> bool {
    let is_error_code = code
        .strip_prefix('E')
        .is_some_and(|digits| digits.chars().all(|ch| ch.is_ascii_digit()));
    !code.is_empty() && !is_error_code
}

fn short_name(code: &str) -> &str {
    code.strip_prefix("clippy::").unwrap_or(code)
}

/// Текст clippy вместе с причиной, заданной в `clippy.toml`.
/// Служебные примечания о том, где включён lint, причиной не считаются.
fn own_words(message: &str, notes: &[String]) -> String {
    let is_service = |note: &&String| {
        note.starts_with("requested on the command line") || note.starts_with("`#[")
    };
    match notes.iter().find(|note| !is_service(note)) {
        Some(reason) => format!("{message}: {reason}"),
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: &str, code: &str, primary: bool) -> String {
        format!(
            r#"{{"reason":"compiler-message","message":{{"rendered":"R","level":"{level}","code":{code},"message":"M","children":[{{"level":"help","message":"h"}},{{"level":"note","message":"N"}}],"spans":[{{"file_name":"src/a.rs","line_start":7,"is_primary":{primary}}}]}}}}"#
        )
    }

    #[test]
    fn known_lint_becomes_a_finding_with_its_principle() {
        let diagnostic = parse_cargo_line(&line("warning", r#"{"code":"clippy::unwrap_used"}"#, true)).unwrap();
        let Some(Classified::Finding(finding)) = classify(diagnostic) else {
            panic!("ожидалось нарушение");
        };
        assert_eq!((finding.file.as_str(), finding.line), ("src/a.rs", 7));
        assert_eq!((finding.principle, finding.rule.as_str()), (Principle::P2, "unwrap_used"));
    }

    #[test]
    fn configured_lint_reports_reason_from_clippy_toml() {
        let diagnostic = parse_cargo_line(&line("warning", r#"{"code":"clippy::disallowed_types"}"#, true)).unwrap();
        let Some(Classified::Finding(finding)) = classify(diagnostic) else {
            panic!("ожидалось нарушение");
        };
        assert_eq!(finding.hint, "M: N");
    }

    #[test]
    fn unknown_error_is_a_compile_error_and_unknown_warning_is_a_warning() {
        let error = parse_cargo_line(&line("error", r#"{"code":"E0308"}"#, true)).unwrap();
        assert!(matches!(classify(error), Some(Classified::Error(_))));
        let bare = parse_cargo_line(&line("error", "null", true)).unwrap();
        assert!(matches!(classify(bare), Some(Classified::Error(_))));
        let warning = parse_cargo_line(&line("warning", "null", true)).unwrap();
        assert!(matches!(classify(warning), Some(Classified::Warning(Warning { denied: false, .. }))));
    }

    #[test]
    fn lint_raised_to_deny_blocks_but_is_not_a_compile_error() {
        let denied = parse_cargo_line(&line("error", r#"{"code":"clippy::not_unsafe_ptr_arg_deref"}"#, true)).unwrap();
        assert!(matches!(classify(denied), Some(Classified::Warning(Warning { denied: true, .. }))));
    }

    #[test]
    fn wildcard_over_foreign_non_exhaustive_enum_is_not_a_violation() {
        let mut required = parse_cargo_line(&line("warning", r#"{"code":"clippy::wildcard_enum_match_arm"}"#, true)).unwrap();
        required.message = "wildcard matches known variants and will also match future added variants".to_string();
        assert_eq!(classify(required), None);
        let hidden = parse_cargo_line(&line("warning", r#"{"code":"clippy::wildcard_enum_match_arm"}"#, true)).unwrap();
        assert!(matches!(classify(hidden), Some(Classified::Finding(_))));
    }

    #[test]
    fn lines_without_a_code_location_are_ignored() {
        assert_eq!(parse_cargo_line(r#"{"reason":"build-finished","success":true}"#), None);
        assert_eq!(parse_cargo_line(&line("warning", "null", false)), None);
        assert_eq!(parse_cargo_line("warning: not json"), None);
    }
    #[test]
    fn errors_without_primary_span_reach_the_report() {
        for spans in ["[]", r#"[{"file_name":"build.rs","line_start":2}]"#] {
            let event = format!(
                r#"{{"reason":"compiler-message","message":{{"message":"link failed","level":"error","spans":{spans}}}}}"#
            );
            let error = parse_cargo_line(&event).and_then(classify);
            assert!(
                matches!(error,Some(Classified::Error(CompileError{ref rendered,..})) if rendered=="link failed")
            );
        }
    }

    #[test]
    fn bounds_and_exception_flags_map_to_requested_principles() {
        for (name, principle) in [
            ("clippy::allow_attributes", Principle::Exception),
            ("clippy::indexing_slicing", Principle::P4),
        ] {
            assert!(clippy_flags().iter().any(|s| s == name));
            let code = format!(r#"{{"code":"{name}"}}"#);
            let f = parse_cargo_line(&line("warning", &code, true)).and_then(classify);
            assert!(matches!(f,Some(Classified::Finding(f)) if f.principle==principle));
        }
    }
}
