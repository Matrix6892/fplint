//! Лексер Rust: ровно столько, сколько нужно правилам.
//! Комментарии отбрасываются, строки и числа сворачиваются в `Literal`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tok {
    Ident(String),
    Lifetime,
    Punct(char),
    Literal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
}

impl Token {
    pub fn ident(&self) -> Option<&str> {
        if let Tok::Ident(name) = &self.tok {
            Some(name)
        } else {
            None
        }
    }

    pub fn punct(&self) -> Option<char> {
        if let Tok::Punct(ch) = self.tok {
            Some(ch)
        } else {
            None
        }
    }

    pub fn is_ident(&self, name: &str) -> bool {
        self.ident() == Some(name)
    }

    pub fn is_punct(&self, ch: char) -> bool {
        self.punct() == Some(ch)
    }

    pub fn is_lifetime(&self) -> bool {
        self.tok == Tok::Lifetime
    }
}

pub fn lex(src: &str) -> Vec<Token> {
    let chars: Vec<char> = src.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut at = 0;
    let mut line = 1;
    while at < chars.len() {
        let (tok, end) = next_token(&chars, at);
        if let Some(tok) = tok {
            tokens.push(Token { tok, line });
        }
        line += chars.iter().take(end).skip(at).filter(|ch| **ch == '\n').count();
        at = end;
    }
    tokens
}

/// Возвращает токен (или `None` для пробелов и комментариев) и позицию после него.
/// Позиция всегда больше `at`, поэтому цикл в `lex` завершается.
fn next_token(chars: &[char], at: usize) -> (Option<Tok>, usize) {
    let Some(ch) = chars.get(at).copied() else {
        return (None, at + 1);
    };
    let next = chars.get(at + 1).copied();
    if ch.is_whitespace() {
        (None, at + 1)
    } else if ch == '/' && next == Some('/') {
        (None, line_end(chars, at))
    } else if ch == '/' && next == Some('*') {
        (None, block_comment_end(chars, at + 2))
    } else if ch == '"' {
        (Some(Tok::Literal), string_end(chars, at + 1))
    } else if ch == '\'' {
        quote(chars, at)
    } else if ch.is_ascii_digit() {
        (Some(Tok::Literal), number_end(chars, at))
    } else if is_ident_char(ch) {
        word(chars, at)
    } else {
        (Some(Tok::Punct(ch)), at + 1)
    }
}

fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn ident_end(chars: &[char], from: usize) -> usize {
    from + chars.iter().skip(from).take_while(|ch| is_ident_char(**ch)).count()
}

fn line_end(chars: &[char], from: usize) -> usize {
    from + chars.iter().skip(from).take_while(|ch| **ch != '\n').count()
}

/// `from` — позиция после открывающего `/*`. Комментарии в Rust вложенные.
fn block_comment_end(chars: &[char], from: usize) -> usize {
    let mut depth = 1;
    let mut at = from;
    while at < chars.len() {
        let pair = (chars.get(at).copied(), chars.get(at + 1).copied());
        if pair == (Some('/'), Some('*')) {
            depth += 1;
            at += 2;
        } else if pair == (Some('*'), Some('/')) {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += 1;
        }
    }
    chars.len()
}

/// `from` — позиция после открывающей кавычки.
fn string_end(chars: &[char], from: usize) -> usize {
    let mut at = from;
    while let Some(ch) = chars.get(at).copied() {
        if ch == '\\' {
            at += 2;
        } else if ch == '"' {
            return at + 1;
        } else {
            at += 1;
        }
    }
    chars.len()
}

/// `from` — позиция после открывающей кавычки; строка закрывается `"` и `hashes` решётками.
fn raw_string_end(chars: &[char], from: usize, hashes: usize) -> usize {
    let mut at = from;
    while let Some(ch) = chars.get(at).copied() {
        let closing = chars.iter().skip(at + 1).take(hashes).filter(|c| **c == '#').count();
        if ch == '"' && closing == hashes {
            return at + 1 + hashes;
        }
        at += 1;
    }
    chars.len()
}

/// Апостроф открывает символьный литерал (`'a'`, `'\n'`) либо время жизни (`'a`).
fn quote(chars: &[char], at: usize) -> (Option<Tok>, usize) {
    let first = chars.get(at + 1).copied();
    let second = chars.get(at + 2).copied();
    if first == Some('\\') {
        let body = chars.iter().skip(at + 3).take_while(|ch| **ch != '\'').count();
        (Some(Tok::Literal), at + 3 + body + 1)
    } else if second == Some('\'') {
        (Some(Tok::Literal), at + 3)
    } else {
        (Some(Tok::Lifetime), ident_end(chars, at + 1).max(at + 1))
    }
}

fn number_end(chars: &[char], from: usize) -> usize {
    let whole = ident_end(chars, from);
    let has_fraction = chars.get(whole) == Some(&'.')
        && chars.get(whole + 1).is_some_and(|ch| ch.is_ascii_digit());
    if has_fraction {
        ident_end(chars, whole + 1)
    } else {
        whole
    }
}

/// Идентификатор либо строка с префиксом: `b"…"`, `r"…"`, `r#"…"#`, `br#"…"#`, `c"…"`.
fn word(chars: &[char], at: usize) -> (Option<Tok>, usize) {
    let end = ident_end(chars, at);
    let text: String = chars.iter().take(end).skip(at).collect();
    let after = chars.get(end).copied();
    let is_raw_prefix = matches!(text.as_str(), "r" | "br" | "cr");
    let is_plain_prefix = matches!(text.as_str(), "b" | "c");

    if is_plain_prefix && after == Some('"') {
        return (Some(Tok::Literal), string_end(chars, end + 1));
    }
    if !is_raw_prefix {
        return (Some(Tok::Ident(text)), end);
    }

    let hashes = chars.iter().skip(end).take_while(|ch| **ch == '#').count();
    let opens_string = chars.get(end + hashes) == Some(&'"');
    if opens_string {
        (Some(Tok::Literal), raw_string_end(chars, end + hashes + 1, hashes))
    } else if text == "r" && hashes == 1 {
        // Сырой идентификатор: `r#type`.
        let raw_end = ident_end(chars, end + 1);
        let name: String = chars.iter().take(raw_end).skip(end + 1).collect();
        (Some(Tok::Ident(name)), raw_end)
    } else {
        (Some(Tok::Ident(text)), end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idents(src: &str) -> Vec<String> {
        lex(src).iter().filter_map(|t| t.ident().map(str::to_string)).collect()
    }

    #[test]
    fn comments_and_strings_hide_their_content() {
        let src = "let a = \"std::fs\"; // std::fs\n/* std /* nested */ fs */ let b = r#\"x \" y\"#;";
        assert_eq!(idents(src), vec!["let", "a", "let", "b"]);
    }

    #[test]
    fn lifetime_differs_from_char_literal() {
        let tokens = lex("struct A<'a> { c: char } const Q: char = '\\''; const R: char = 'x';");
        assert_eq!(tokens.iter().filter(|t| t.is_lifetime()).count(), 1);
    }

    #[test]
    fn lines_are_counted_through_multiline_tokens() {
        let tokens = lex("a\n/* x\n y */\n\"s\n t\"\nb");
        let b = tokens.iter().find(|t| t.is_ident("b")).unwrap();
        assert_eq!(b.line, 6);
    }

    #[test]
    fn raw_identifier_and_ranges() {
        assert_eq!(idents("let r#type = 1..n;"), vec!["let", "type", "n"]);
    }
}
