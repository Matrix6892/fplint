//! Связь диагностик clippy и rustc с принципами из промпта.

use super::json::{self, Json};
use super::report::{stable_id, CompileError, Finding, Principle, Severity, Warning};

/// Lint, принцип и подсказка «что не так → что сделать».
/// Пустая подсказка означает: взять текст самого clippy (там причина из `clippy.toml`).
const TABLE: &[(&str, Principle, &str)] = &[
    ("clippy::todo", Principle::P1, "тело не написано → допиши его"),
    ("clippy::unimplemented", Principle::P1, "тело не написано → допиши его"),
    ("clippy::unwrap_used", Principle::P2, "путь ошибки не спроектирован → вариант ошибки и `?`"),
    ("clippy::expect_used", Principle::P2, "путь ошибки не спроектирован → вариант ошибки и `?`; если сбой невозможен — `#[expect(clippy::expect_used, reason = \"почему\")]`"),
    ("clippy::panic", Principle::P2, "паника вместо ошибки → верни `Err`"),
    ("clippy::let_underscore_must_use", Principle::P2, "результат отброшен → обработай или верни; для намеренного сброса (Drop/shutdown) — `#[expect(clippy::let_underscore_must_use, reason = \"…\")]`, не пустой `if .is_err() {}` и не `.ok()`"),
    ("clippy::disallowed_methods", Principle::P2, ""),
    ("clippy::wildcard_enum_match_arm", Principle::P3, "`_` скрывает варианты → перечисли их"),
    ("clippy::struct_excessive_bools", Principle::P3, "набор флагов → enum состояний"),
    ("clippy::fn_params_excessive_bools", Principle::P3, "флаги в аргументах → enum или отдельные функции"),
    ("clippy::cast_possible_truncation", Principle::P4, "сужение числа через `as` теряет старшие биты → `TryFrom`"),
    ("clippy::cast_sign_loss", Principle::P4, "приведение со сменой знака через `as` → `TryFrom`"),
    ("clippy::cast_possible_wrap", Principle::P4, "приведение через `as` может переполнить знак → `TryFrom`"),
    ("clippy::cast_lossless", Principle::P4, "расширяющий `as` → явный `From::from`"),
    ("clippy::as_conversions", Principle::P4, "`as` молча меняет значение → `From` или `TryFrom`"),
    ("unsafe_code", Principle::P5, "`unsafe` → безопасная конструкция; иначе `#[expect(unsafe_code, reason = \"…\")]`"),
    ("clippy::disallowed_types", Principle::P5, ""),
    ("clippy::too_many_lines", Principle::P7, "функция слишком длинная → выдели осмысленные стадии с чистым возвращаемым типом (без `Result<Result<..>>` и раздувания аргументов)"),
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

/// Профильные аргументы `cargo clippy -- …`: в `autoregressive` и `standard`
/// вместо тотального `as_conversions` включаются гранулярные P4-проверки
/// (`cast_possible_truncation`, `cast_sign_loss`, `cast_possible_wrap`, `cast_lossless`).
/// В `strict` или при явном `[rules] as_conversions = "..."` сохраняется `as_conversions`.
pub fn clippy_flags_for(settings: &super::config::Settings) -> Vec<String> {
    let strict_as = settings.profile == super::config::Profile::Strict
        || settings
            .rules
            .get("as_conversions")
            .is_some_and(Option::is_some);
    TABLE
        .iter()
        .filter(|(lint, _, _)| *lint != "clippy::as_conversions" || strict_as)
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
    pub col: usize,
    pub context: String,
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
    match cargo_event(line).ok()? {
        CargoEvent::Diagnostic(d) => Some(*d),
        CargoEvent::Other | CargoEvent::Finished(_) => None,
    }
}

pub enum CargoEvent {
    Diagnostic(Box<Diagnostic>),
    Finished(bool),
    Other,
}

pub fn cargo_event(line: &str) -> Result<CargoEvent, String> {
    let event = json::parse(line).map_err(|e| format!("invalid cargo JSON at byte {}", e.at))?;
    classify_event(&event)
}

fn classify_event(event: &Json) -> Result<CargoEvent, String> {
    match event
        .get("reason")
        .and_then(Json::text)
        .ok_or("missing cargo reason")?
    {
        "build-finished" => match event.get("success") {
            Some(Json::Bool(ok)) => Ok(CargoEvent::Finished(*ok)),
            _ => Err("invalid build-finished event".into()),
        },
        "compiler-message" => diagnostic(event, event.get("message").ok_or("missing diagnostic")?),
        _ => Ok(CargoEvent::Other),
    }
}

fn diagnostic(event: &Json, message: &Json) -> Result<CargoEvent, String> {
    let level = match message
        .get("level")
        .and_then(Json::text)
        .ok_or("missing diagnostic level")?
    {
        "error" => Level::Error,
        "warning" => Level::Warning,
        "note" | "failure-note" | "help" => return Ok(CargoEvent::Other),
        other => return Err(format!("unknown diagnostic level: {other}")),
    };
    let spans = read_spans(message);
    let primary = spans.iter().find(|span| span.is_primary);
    if level == Level::Warning && primary.is_none() {
        return Ok(CargoEvent::Other);
    }
    let location = primary;
    let file = location
        .map(|s| s.file.clone())
        .unwrap_or_else(|| "<unknown>".into());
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

    Ok(CargoEvent::Diagnostic(Box::new(Diagnostic {
        level,
        code: message
            .get("code")
            .and_then(|code| code.get("code"))
            .and_then(Json::text)
            .map(str::to_string),
        message: text_of(message.get("message")),
        col: location.map_or(0, |p| p.column_start),
        context: location.and_then(|p| p.text.first()).cloned().unwrap_or_default(),
        notes,
        file,
        line,
        spans,
        children,
        package_id: string(event, "package_id"),
        rendered: text_of(message.get("rendered")),
    })))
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
                file: string(s, "file_name")
                    .unwrap_or_default()
                    .replace('\\', "/"),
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

/// `TryFrom<f64> for f32` does not exist in Rust `std`; `as f32` is the sole
/// standard IEEE-754 float-rounding operator (unlike integer or float-to-int truncation).
const F64_TO_F32_CAST: &str = "casting `f64` to `f32`";

/// `None` — диагностика по замыслу не является нарушением.
pub fn classify(diagnostic: Diagnostic) -> Option<Classified> {
    classify_for(diagnostic, super::config::Profile::Autoregressive)
}

/// Profile-aware classification: outside `strict`, `f64 as f32` rounding is exempted
/// while integer and float-to-int truncations remain errors.
pub fn classify_for(diagnostic: Diagnostic, profile: super::config::Profile) -> Option<Classified> {
    let code = diagnostic.code.clone().unwrap_or_default();
    if code == "clippy::wildcard_enum_match_arm" && diagnostic.message.starts_with(REQUIRED_WILDCARD) {
        return None;
    }
    if code == "clippy::cast_possible_truncation"
        && profile != super::config::Profile::Strict
        && diagnostic.message.contains(F64_TO_F32_CAST)
    {
        return None;
    }
    let known = TABLE.iter().find(|(lint, _, _)| *lint == code);
    let classified = match (known, diagnostic.level) {
        (Some((_, principle, hint)), Level::Error | Level::Warning) => Classified::Finding(Finding {
            stable_id: stable_id(short_name(&code), &diagnostic.file, &diagnostic.context),
            col: diagnostic.col,
            severity: Severity::Error,
            file: diagnostic.file,
            line: diagnostic.line,
            principle: *principle,
            rule: short_name(&code).to_string(),
            hint: if hint.is_empty() {
                own_words(&diagnostic.message, &diagnostic.notes)
            } else {
                (*hint).to_string()
            },
        }),
        (None, Level::Error) if !is_lint_name(&code) => Classified::Error(CompileError {
            file: diagnostic.file,
            line: diagnostic.line,
            message: diagnostic.message,
            rendered: diagnostic.rendered,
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
    let is_service =
        |note: &&String| note.starts_with("requested on the command line") || note.starts_with("`#[");
    match notes.iter().find(|note| !is_service(note)) {
        Some(reason) => format!("{message}: {reason}"),
        None => message.to_string(),
    }
}

pub fn build_result(stdout: &str, r: &mut super::report::Report) -> Result<(Option<bool>, bool), String> {
    build_result_for(stdout, super::config::Profile::Autoregressive, r)
}

pub fn build_result_for(
    stdout: &str,
    profile: super::config::Profile,
    r: &mut super::report::Report,
) -> Result<(Option<bool>, bool), String> {
    let mut finished = None;
    let mut explained = false;
    for line in stdout.lines() {
        let event = json::parse(line).map_err(|e| format!("invalid cargo JSON at byte {}", e.at))?;
        if event.get("reason").and_then(Json::text) == Some("compiler-message") {
            r.coverage.raw_clippy_bytes += event
                .get("message")
                .and_then(|m| m.get("rendered"))
                .and_then(Json::text)
                .map_or(0, str::len);
        }
        match classify_event(&event)? {
            CargoEvent::Other => {}
            CargoEvent::Finished(ok) => {
                if finished.replace(ok).is_some() {
                    return Err("duplicate cargo build-finished".into());
                }
            }
            CargoEvent::Diagnostic(d) => {
                let denied = d.level == Level::Error;
                match classify_for(*d, profile) {
                    Some(Classified::Error(e)) => {
                        explained = true;
                        r.errors.push(e);
                    }
                    Some(Classified::Finding(f)) => {
                        if denied {
                            explained = true;
                            r.warnings.push(Warning {
                                file: f.file.clone(),
                                line: f.line,
                                rule: f.rule.clone(),
                                message: f.hint.clone(),
                                denied: true,
                            });
                        }
                        r.findings.push(f);
                    }
                    Some(Classified::Warning(w)) => {
                        explained |= w.denied;
                        r.warnings.push(w);
                    }
                    None => {}
                }
            }
        }
    }
    Ok((finished, explained))
}

pub fn record_build(
    stdout: &[u8],
    exit_ok: bool,
    cause: &str,
    r: &mut super::report::Report,
) -> Result<(), String> {
    record_build_for(
        stdout,
        exit_ok,
        cause,
        super::config::Profile::Autoregressive,
        r,
    )
}

pub fn record_build_for(
    stdout: &[u8],
    exit_ok: bool,
    cause: &str,
    profile: super::config::Profile,
    r: &mut super::report::Report,
) -> Result<(), String> {
    let c = &mut r.coverage;
    c.clippy_ran = true;
    c.clippy_exit_ok = exit_ok;

    let stdout = std::str::from_utf8(stdout).map_err(|e| format!("cargo clippy: {e}"))?;
    let (finished, explained) =
        build_result_for(stdout, profile, r).map_err(|e| format!("{e}: {}", cause))?;
    r.coverage.build_finished_ok = finished == Some(true);
    if finished.is_none() || ((!exit_ok || finished == Some(false)) && !explained) {
        return Err(format!(
            "cargo clippy incomplete (build-finished={finished:?}): {}",
            cause
        ));
    }
    Ok(())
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
        let diagnostic =
            parse_cargo_line(&line("warning", r#"{"code":"clippy::unwrap_used"}"#, true)).unwrap();
        let Some(Classified::Finding(finding)) = classify(diagnostic) else {
            panic!("ожидалось нарушение");
        };
        assert_eq!((finding.file.as_str(), finding.line), ("src/a.rs", 7));
        assert_eq!(
            (finding.principle, finding.rule.as_str()),
            (Principle::P2, "unwrap_used")
        );
    }

    #[test]
    fn configured_lint_reports_reason_from_clippy_toml() {
        let diagnostic =
            parse_cargo_line(&line("warning", r#"{"code":"clippy::disallowed_types"}"#, true)).unwrap();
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
        assert!(matches!(
            classify(warning),
            Some(Classified::Warning(Warning { denied: false, .. }))
        ));
    }

    #[test]
    fn lint_raised_to_deny_blocks_but_is_not_a_compile_error() {
        let denied = parse_cargo_line(&line(
            "error",
            r#"{"code":"clippy::not_unsafe_ptr_arg_deref"}"#,
            true,
        ))
        .unwrap();
        assert!(matches!(
            classify(denied),
            Some(Classified::Warning(Warning { denied: true, .. }))
        ));
    }

    #[test]
    fn wildcard_over_foreign_non_exhaustive_enum_is_not_a_violation() {
        let mut required = parse_cargo_line(&line(
            "warning",
            r#"{"code":"clippy::wildcard_enum_match_arm"}"#,
            true,
        ))
        .unwrap();
        required.message =
            "wildcard matches known variants and will also match future added variants".to_string();
        assert_eq!(classify(required), None);
        let hidden = parse_cargo_line(&line(
            "warning",
            r#"{"code":"clippy::wildcard_enum_match_arm"}"#,
            true,
        ))
        .unwrap();
        assert!(matches!(classify(hidden), Some(Classified::Finding(_))));
    }

    #[test]
    fn spanless_errors_and_incomplete_event_streams() {
        use super::super::report::{verdict, Report, Verdict};
        let error = line("error", "null", false);
        let done = r#"{"reason":"build-finished","success":false}"#;
        let mut r = Report::default();
        record_build(format!("{error}\n{done}").as_bytes(), false, "failure", &mut r).unwrap();
        assert_eq!((&*r.errors[0].file, r.errors[0].line), ("<unknown>", 0));
        assert_eq!(verdict(&r), Verdict::Violations);
        for stream in [
            error.as_str(),
            "malformed",
            done,
            "",
            r#"{"reason":"build-finished","success":0}"#,
        ] {
            assert!(record_build(stream.as_bytes(), true, "cause", &mut Report::default()).is_err());
        }
        assert!(matches!(
            cargo_event(r#"{"reason":"compiler-artifact"}"#),
            Ok(CargoEvent::Other)
        ));
    }

    #[test]
    fn lines_without_a_code_location_are_ignored() {
        assert_eq!(
            parse_cargo_line(r#"{"reason":"build-finished","success":true}"#),
            None
        );
        assert_eq!(parse_cargo_line(&line("warning", "null", false)), None);
        assert_eq!(parse_cargo_line("warning: not json"), None);
    }

    #[test]
    fn f64_to_f32_rounding_is_exempt_outside_strict_while_int_truncation_stays_error() {
        use super::super::config::Profile;
        let mut f64_cast = parse_cargo_line(&line(
            "warning",
            r#"{"code":"clippy::cast_possible_truncation"}"#,
            true,
        ))
        .unwrap();
        f64_cast.message = "casting `f64` to `f32` may truncate the value".to_string();
        assert_eq!(classify_for(f64_cast.clone(), Profile::Autoregressive), None);
        assert_eq!(classify_for(f64_cast.clone(), Profile::Standard), None);
        assert!(matches!(
            classify_for(f64_cast, Profile::Strict),
            Some(Classified::Finding(_))
        ));

        let mut int_cast = parse_cargo_line(&line(
            "warning",
            r#"{"code":"clippy::cast_possible_truncation"}"#,
            true,
        ))
        .unwrap();
        int_cast.message = "casting `usize` to `u32` may truncate the value".to_string();
        assert!(matches!(
            classify_for(int_cast, Profile::Autoregressive),
            Some(Classified::Finding(_))
        ));
    }
}
