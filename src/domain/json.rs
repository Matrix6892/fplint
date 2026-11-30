//! Минимальный разбор JSON для сообщений `cargo --message-format=json`.
//! Каждая функция получает байты и позицию и возвращает значение и новую позицию.

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// Число хранится текстом: анализатору нужны только номера строк.
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

#[derive(Debug, PartialEq, Eq)]
pub struct JsonError {
    pub at: usize,
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        if let Json::Obj(fields) = self {
            fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        } else {
            None
        }
    }

    pub fn text(&self) -> Option<&str> {
        if let Json::Str(text) = self {
            Some(text)
        } else {
            None
        }
    }

    pub fn number(&self) -> Option<usize> {
        if let Json::Num(digits) = self {
            digits.parse().ok()
        } else {
            None
        }
    }

    pub fn is_true(&self) -> bool {
        *self == Json::Bool(true)
    }

    pub fn items(&self) -> &[Json] {
        if let Json::Arr(items) = self {
            items
        } else {
            &[]
        }
    }
}

pub fn parse(text: &str) -> Result<Json, JsonError> {
    let bytes = text.as_bytes();
    let (parsed, end) = value(bytes, skip_space(bytes, 0), 0)?;
    let rest = skip_space(bytes, end);
    if rest == bytes.len() {
        Ok(parsed)
    } else {
        Err(JsonError { at: rest })
    }
}

fn skip_space(bytes: &[u8], from: usize) -> usize {
    let spaces = bytes
        .iter()
        .skip(from)
        .take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .count();
    from + spaces
}

fn value(bytes: &[u8], at: usize, depth: usize) -> Result<(Json, usize), JsonError> {
    if depth > 96 {
        return Err(JsonError { at });
    }
    match bytes.get(at).copied() {
        Some(b'{') => parse_object(bytes, at + 1, depth + 1),
        Some(b'[') => parse_array(bytes, at + 1, depth + 1),
        Some(b'"') => {
            let (text, end) = string(bytes, at + 1)?;
            Ok((Json::Str(text), end))
        }
        Some(b't') => keyword(bytes, at, "true", Json::Bool(true)),
        Some(b'f') => keyword(bytes, at, "false", Json::Bool(false)),
        Some(b'n') => keyword(bytes, at, "null", Json::Null),
        Some(byte) if byte == b'-' || byte.is_ascii_digit() => number(bytes, at),
        Some(_) | None => Err(JsonError { at }),
    }
}

fn keyword(bytes: &[u8], at: usize, word: &str, parsed: Json) -> Result<(Json, usize), JsonError> {
    let end = at + word.len();
    if bytes.get(at..end) == Some(word.as_bytes()) {
        Ok((parsed, end))
    } else {
        Err(JsonError { at })
    }
}

fn digits(bytes: &[u8], at: usize) -> Result<usize, JsonError> {
    let n = bytes
        .get(at..)
        .ok_or(JsonError { at })?
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if n == 0 {
        Err(JsonError { at })
    } else {
        Ok(at + n)
    }
}

fn number(bytes: &[u8], at: usize) -> Result<(Json, usize), JsonError> {
    let start = at + usize::from(bytes.get(at) == Some(&b'-'));
    let mut end = if bytes.get(start) == Some(&b'0') {
        start + 1
    } else {
        digits(bytes, start)?
    };
    if bytes.get(end) == Some(&b'.') {
        end = digits(bytes, end + 1)?;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        end += 1;
        end += usize::from(matches!(bytes.get(end), Some(b'+' | b'-')));
        end = digits(bytes, end)?;
    }
    let text =
        std::str::from_utf8(bytes.get(at..end).ok_or(JsonError { at })?).map_err(|_| JsonError { at })?;
    Ok((Json::Num(text.to_owned()), end))
}

fn parse_array(bytes: &[u8], start: usize, depth: usize) -> Result<(Json, usize), JsonError> {
    let mut items: Vec<Json> = Vec::new();
    let mut at = skip_space(bytes, start);
    if bytes.get(at) == Some(&b']') {
        return Ok((Json::Arr(items), at + 1));
    }
    loop {
        let (item, end) = value(bytes, skip_space(bytes, at), depth)?;
        items.push(item);
        at = skip_space(bytes, end);
        match bytes.get(at).copied() {
            Some(b',') => at += 1,
            Some(b']') => return Ok((Json::Arr(items), at + 1)),
            Some(_) | None => return Err(JsonError { at }),
        }
    }
}

fn parse_object(bytes: &[u8], start: usize, depth: usize) -> Result<(Json, usize), JsonError> {
    let mut fields: Vec<(String, Json)> = Vec::new();
    let mut at = skip_space(bytes, start);
    if bytes.get(at) == Some(&b'}') {
        return Ok((Json::Obj(fields), at + 1));
    }
    loop {
        let key_start = skip_space(bytes, at);
        if bytes.get(key_start) != Some(&b'"') {
            return Err(JsonError { at: key_start });
        }
        let (key, key_end) = string(bytes, key_start + 1)?;
        let colon = skip_space(bytes, key_end);
        if bytes.get(colon) != Some(&b':') {
            return Err(JsonError { at: colon });
        }
        let (field, end) = value(bytes, skip_space(bytes, colon + 1), depth)?;
        fields.push((key, field));
        at = skip_space(bytes, end);
        match bytes.get(at).copied() {
            Some(b',') => at += 1,
            Some(b'}') => return Ok((Json::Obj(fields), at + 1)),
            Some(_) | None => return Err(JsonError { at }),
        }
    }
}

/// `start` указывает на первый байт после открывающей кавычки.
fn string(bytes: &[u8], start: usize) -> Result<(String, usize), JsonError> {
    let mut raw: Vec<u8> = Vec::new();
    let mut at = start;
    loop {
        match bytes.get(at).copied() {
            Some(b'"') => {
                let text = String::from_utf8(raw).map_err(|_| JsonError { at })?;
                return Ok((text, at + 1));
            }
            Some(b'\\') => {
                let (ch, end) = escape(bytes, at + 1)?;
                let mut buffer = [0u8; 4];
                raw.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
                at = end;
            }
            Some(0..=31) => return Err(JsonError { at }),
            Some(byte) => {
                raw.push(byte);
                at += 1;
            }
            None => return Err(JsonError { at }),
        }
    }
}

fn escape(bytes: &[u8], at: usize) -> Result<(char, usize), JsonError> {
    let simple = |ch: char| Ok((ch, at + 1));
    match bytes.get(at).copied() {
        Some(b'n') => simple('\n'),
        Some(b't') => simple('\t'),
        Some(b'r') => simple('\r'),
        Some(b'b') => simple('\u{8}'),
        Some(b'f') => simple('\u{c}'),
        Some(b'/') => simple('/'),
        Some(b'\\') => simple('\\'),
        Some(b'"') => simple('"'),
        Some(b'u') => unicode(bytes, at + 1),
        Some(_) | None => Err(JsonError { at }),
    }
}

fn hex4(bytes: &[u8], at: usize) -> Result<u32, JsonError> {
    let digits = bytes.get(at..at + 4).ok_or(JsonError { at })?;
    let text = std::str::from_utf8(digits).map_err(|_| JsonError { at })?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return Err(JsonError { at });
    }
    u32::from_str_radix(text, 16).map_err(|_| JsonError { at })
}

/// `\uXXXX`, включая суррогатную пару `😀`.
fn unicode(bytes: &[u8], at: usize) -> Result<(char, usize), JsonError> {
    let first = hex4(bytes, at)?;
    let after_first = at + 4;
    let is_high_surrogate = (0xD800..0xDC00).contains(&first);
    let has_second = bytes.get(after_first..after_first + 2) == Some(b"\\u".as_slice());
    if is_high_surrogate && has_second {
        let second = hex4(bytes, after_first + 2)?;
        if (0xDC00..0xE000).contains(&second) {
            let code = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
            let ch = char::from_u32(code).ok_or(JsonError { at })?;
            return Ok((ch, after_first + 6));
        }
    }
    let ch = char::from_u32(first).ok_or(JsonError { at })?;
    Ok((ch, after_first))
}

pub fn escape_json_str(value: &str) -> String {
    let mut result = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\t' => result.push_str("\\t"),
            '\r' => result.push_str("\\r"),
            '\0'..='\u{1f}' => result.push_str(&format!("\\u{:04x}", u32::from(ch))),
            _ => result.push(ch),
        }
    }
    result.push('"');
    result
}

macro_rules! object {
    ($($key:ident => $value:expr),+ $(,)?) => {{
        let fields = [$(format!("\"{}\":{}", stringify!($key), $value)),+];
        format!("{{{}}}", fields.join(","))
    }};
}

pub(crate) use object;

pub fn array<T>(items: &[T], encode: impl Fn(&T) -> String) -> String {
    let values: Vec<_> = items.iter().map(encode).collect();
    format!("[{}]", values.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_message() {
        let parsed =
            parse(r#"{"reason":"x","message":{"spans":[{"line_start":12,"is_primary":true}],"code":null}}"#)
                .unwrap();
        let span = &parsed.get("message").unwrap().get("spans").unwrap().items()[0];
        assert_eq!(span.get("line_start").unwrap().number(), Some(12));
        assert!(span.get("is_primary").unwrap().is_true());
        assert_eq!(parsed.get("message").unwrap().get("code"), Some(&Json::Null));
    }

    #[test]
    fn decodes_escapes_and_surrogate_pairs() {
        let parsed = parse(r#""a\n\"b\" ф \uD83D\uDE00 ж""#).unwrap();
        assert_eq!(parsed.text(), Some("a\n\"b\" ф 😀 ж"));
    }

    #[test]
    fn adversarial_strings_and_prefixes() {
        let mut state = 12345678u32;
        for _ in 0..600 {
            let mut input = String::new();
            for i in 0..32 {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let value = if i % 2 == 0 { state % 128 } else { state % 0x110000 };
                input.push(char::from_u32(value).unwrap_or('?'));
            }
            let encoded = escape_json_str(&input);
            assert_eq!(parse(&encoded), Ok(Json::Str(input.clone())));
            for (n, _) in input.char_indices() {
                let _result = parse(&input[..n]);
            }
            for (n, _) in encoded.char_indices() {
                assert!(parse(&encoded[..n]).is_err());
            }
        }
        for invalid in ["01", "1e+", "-", "0.", "[1,]", "\"\x05\"", "1\x0c"] {
            assert!(parse(invalid).is_err());
        }
        assert!(parse(&"[".repeat(10000)).is_err());
    }

    #[test]
    fn rejects_truncated_input() {
        assert!(parse(r#"{"a": [1, 2"#).is_err());
        assert!(parse(r#"{"a": 1} x"#).is_err());
    }
}
