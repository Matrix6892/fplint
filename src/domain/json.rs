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
            fields.iter().find(|(name, _)| name == key).map(|(_, value)| value)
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
    let (parsed, end) = value(bytes, skip_space(bytes, 0))?;
    let rest = skip_space(bytes, end);
    if rest == bytes.len() {
        Ok(parsed)
    } else {
        Err(JsonError { at: rest })
    }
}

fn skip_space(bytes: &[u8], from: usize) -> usize {
    let spaces = bytes.iter().skip(from).take_while(|b| b.is_ascii_whitespace()).count();
    from + spaces
}

fn value(bytes: &[u8], at: usize) -> Result<(Json, usize), JsonError> {
    match bytes.get(at).copied() {
        Some(b'{') => object(bytes, at + 1),
        Some(b'[') => array(bytes, at + 1),
        Some(b'"') => {
            let (text, end) = string(bytes, at + 1)?;
            Ok((Json::Str(text), end))
        }
        Some(b't') => keyword(bytes, at, "true", Json::Bool(true)),
        Some(b'f') => keyword(bytes, at, "false", Json::Bool(false)),
        Some(b'n') => keyword(bytes, at, "null", Json::Null),
        Some(byte) if byte == b'-' || byte.is_ascii_digit() => Ok(number(bytes, at)),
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

fn number(bytes: &[u8], at: usize) -> (Json, usize) {
    let is_number_byte = |b: &&u8| b.is_ascii_digit() || matches!(**b, b'-' | b'+' | b'.' | b'e' | b'E');
    let digits: Vec<u8> = bytes.iter().skip(at).take_while(is_number_byte).copied().collect();
    let end = at + digits.len();
    (Json::Num(String::from_utf8_lossy(&digits).into_owned()), end)
}

fn array(bytes: &[u8], start: usize) -> Result<(Json, usize), JsonError> {
    let mut items: Vec<Json> = Vec::new();
    let mut at = skip_space(bytes, start);
    if bytes.get(at) == Some(&b']') {
        return Ok((Json::Arr(items), at + 1));
    }
    loop {
        let (item, end) = value(bytes, skip_space(bytes, at))?;
        items.push(item);
        at = skip_space(bytes, end);
        match bytes.get(at).copied() {
            Some(b',') => at += 1,
            Some(b']') => return Ok((Json::Arr(items), at + 1)),
            Some(_) | None => return Err(JsonError { at }),
        }
    }
}

fn object(bytes: &[u8], start: usize) -> Result<(Json, usize), JsonError> {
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
        let (field, end) = value(bytes, skip_space(bytes, colon + 1))?;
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
            let ch = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
            return Ok((ch, after_first + 6));
        }
    }
    let ch = char::from_u32(first).unwrap_or(char::REPLACEMENT_CHARACTER);
    Ok((ch, after_first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested_message() {
        let parsed = parse(r#"{"reason":"x","message":{"spans":[{"line_start":12,"is_primary":true}],"code":null}}"#).unwrap();
        let span = &parsed.get("message").unwrap().get("spans").unwrap().items()[0];
        assert_eq!(span.get("line_start").unwrap().number(), Some(12));
        assert!(span.get("is_primary").unwrap().is_true());
        assert_eq!(parsed.get("message").unwrap().get("code"), Some(&Json::Null));
    }

    #[test]
    fn decodes_escapes_and_surrogate_pairs() {
        let parsed = parse(r#""a\n\"b\" ф 😀 ж""#).unwrap();
        assert_eq!(parsed.text(), Some("a\n\"b\" ф 😀 ж"));
    }

    #[test]
    fn rejects_truncated_input() {
        assert!(parse(r#"{"a": [1, 2"#).is_err());
        assert!(parse(r#"{"a": 1} x"#).is_err());
    }
}
