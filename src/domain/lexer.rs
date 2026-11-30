//! Лексер Rust: ровно столько, сколько нужно правилам.
//! Комментарии отбрасываются, строки и числа сворачиваются в `Literal`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tok<S = String> {
    Ident(S),
    Lifetime(S),
    Punct(char),
    Literal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token<S = String> {
    pub tok: Tok<S>,
    pub line: usize,
    pub col: usize,
    pub start: usize,
    pub end: usize,
    pub(crate) close_distance: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
// fplint: allow(struct-lifetime): comment text is a local view into the scanned source
pub struct Comment<'a> {
    pub line: usize,
    pub col: usize,
    pub text: &'a str,
    pub is_doc: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

#[derive(Debug)]
// fplint: allow(struct-lifetime): the scan borrows its caller's source until rule evaluation completes
pub struct LexOutput<'a, S> {
    pub tokens: Vec<Token<S>>,
    pub comments: Vec<Comment<'a>>,
    pub errors: Vec<LexError>,
}

impl<S: AsRef<str>> Token<S> {
    pub fn ident(&self) -> Option<&str> {
        if let Tok::Ident(name) = &self.tok {
            Some(name.as_ref())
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
        matches!(self.tok, Tok::Lifetime(_))
    }
}

pub fn lex(src: &str) -> Vec<Token> {
    tokenize(src).tokens
}

/// Columns count Unicode scalar values. Offsets index the original UTF-8 bytes.
pub fn lex_full(src: &str) -> LexOutput<'_, &str> {
    tokenize(src)
}

fn tokenize<'a, S: From<&'a str>>(src: &'a str) -> LexOutput<'a, S> {
    let mut output = LexOutput {
        tokens: Vec::new(),
        comments: Vec::new(),
        errors: Vec::new(),
    };
    let mut rest = src;
    let (mut line, mut col) = (1, 1);
    while let Some(&byte) = rest.as_bytes().first() {
        if byte == b' ' || byte == b'\t' {
            let len = rest
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            rest = &rest[len..];
            col += len;
            continue;
        }
        let ch = if byte.is_ascii() {
            char::from(byte)
        } else if let Some(ch) = rest.chars().next() {
            ch
        } else {
            break;
        };
        let (kind, len) = scan(rest, ch);
        let (piece, next) = rest.split_at(len);
        let start = src.len() - rest.len();
        match kind {
            Piece::Token(tok) => output.tokens.push(Token {
                tok,
                line,
                col,
                start,
                end: start + len,
                close_distance: 0,
            }),
            Piece::Comment => output.comments.push(Comment {
                line,
                col,
                text: piece,
                is_doc: doc_comment(piece),
            }),
            Piece::Error(message) => output.errors.push(LexError {
                line,
                col,
                message: message.into(),
            }),
            Piece::Space => {}
        }
        if len == 1 && byte != b'\n' {
            col += 1;
        } else {
            for scalar in piece.chars() {
                if scalar == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
            }
        }
        rest = next;
    }
    output
}

enum Piece<S> {
    Token(Tok<S>),
    Comment,
    Space,
    Error(&'static str),
}

fn doc_comment(s: &str) -> bool {
    s.starts_with("//!")
        || s.starts_with("/*!")
        || (s.starts_with("///") && !s.starts_with("////"))
        || (s.starts_with("/**") && !s.starts_with("/***") && s != "/**/")
}

fn word_len(s: &str) -> usize {
    s.find(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        .unwrap_or(s.len())
}

fn delimited<S>(
    end: Option<usize>,
    len: usize,
    kind: Piece<S>,
    problem: &'static str,
) -> (Piece<S>, usize) {
    match end {
        Some(end) => (kind, end),
        None => (Piece::Error(problem), len),
    }
}

fn scan<'a, S: From<&'a str>>(s: &'a str, ch: char) -> (Piece<S>, usize) {
    if ch.is_whitespace() {
        return (Piece::Space, ch.len_utf8());
    }
    if s.starts_with("//") {
        return (Piece::Comment, s.find('\n').unwrap_or(s.len()));
    }
    if let Some(body) = s.strip_prefix("/*") {
        return delimited(
            block_end(body),
            s.len(),
            Piece::Comment,
            "unclosed block comment",
        );
    }
    if let Some(result) = literal(s) {
        return result;
    }
    if let Some(body) = s.strip_prefix('\'') {
        let end = 1 + word_len(body);
        return (
            Piece::Token(Tok::Lifetime(s.get(..end).unwrap_or(s).into())),
            end,
        );
    }
    if ch.is_alphanumeric() || ch == '_' {
        if let Some(raw) = s.strip_prefix("r#").filter(|raw| word_len(raw) > 0) {
            let end = word_len(raw);
            return (
                Piece::Token(Tok::Ident(raw.get(..end).unwrap_or(raw).into())),
                2 + end,
            );
        }
        let mut end = word_len(s);
        if ch.is_ascii_digit() {
            if let Some(frac) = s
                .get(end..)
                .and_then(|t| t.strip_prefix('.'))
                .filter(|t| t.starts_with(|c: char| c.is_ascii_digit()))
            {
                end += 1 + word_len(frac);
            }
            return (Piece::Token(Tok::Literal), end);
        }
        return (
            Piece::Token(Tok::Ident(s.get(..end).unwrap_or(s).into())),
            end,
        );
    }
    (Piece::Token(Tok::Punct(ch)), ch.len_utf8())
}

fn block_end(body: &str) -> Option<usize> {
    let mut depth = 1;
    let mut rest = body;
    while let Some(pos) = rest.find(['/', '*']) {
        let tail = rest.get(pos..)?;
        if let Some(next) = tail.strip_prefix("*/") {
            rest = next;
            depth -= 1;
            if depth == 0 {
                return Some(2 + body.len() - rest.len());
            }
        } else if let Some(next) = tail.strip_prefix("/*") {
            depth += 1;
            rest = next;
        } else {
            rest = tail.get(1..)?;
        }
    }
    None
}

fn quoted_end(body: &str, quote: char) -> Option<usize> {
    let mut chars = body.char_indices();
    while let Some((index, ch)) = chars.next() {
        if ch == quote {
            return Some(index + 1);
        }
        if ch == '\\' {
            chars.next();
        }
    }
    None
}

fn raw_string_end(body: &str, hashes: &str) -> Option<usize> {
    body.match_indices('"')
        .map(|(at, _)| at + 1)
        .find(|at| body.get(*at..).is_some_and(|tail| tail.starts_with(hashes)))
        .map(|at| at + hashes.len())
}

fn literal<S>(s: &str) -> Option<(Piece<S>, usize)> {
    let raw = s
        .strip_prefix("br")
        .or_else(|| s.strip_prefix("cr"))
        .or_else(|| s.strip_prefix('r'));
    if let Some(prefix) = raw {
        let tail = prefix.trim_start_matches('#');
        if let Some(body) = tail.strip_prefix('"') {
            let hashes = prefix.get(..prefix.len() - tail.len())?;
            let end = raw_string_end(body, hashes).map(|n| s.len() - body.len() + n);
            return Some(delimited(
                end,
                s.len(),
                Piece::Token(Tok::Literal),
                "unclosed raw string",
            ));
        }
    }
    let plain = s.strip_prefix(['b', 'c']).unwrap_or(s);
    let (quote, body) = if let Some(body) = plain.strip_prefix('"') {
        ('"', body)
    } else {
        let body = s.strip_prefix("b'").or_else(|| s.strip_prefix('\''))?;
        if !s.starts_with("b'") && !body.starts_with('\\') && body.chars().nth(1) != Some('\'') {
            return None;
        }
        ('\'', body)
    };
    let end = quoted_end(body, quote).map(|n| s.len() - body.len() + n);
    Some(delimited(
        end,
        s.len(),
        Piece::Token(Tok::Literal),
        "unclosed quoted literal",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_chars_and_lifetime_names() {
        let src = "b'x' b'\\'' 'outer: 'static";
        let ts = lex(src);
        assert_eq!(ts.len(), 5);
        assert_eq!(ts[0].tok, Tok::Literal);
        assert_eq!(ts[1].tok, Tok::Literal);
        assert_eq!(ts[2].tok, Tok::Lifetime("'outer".into()));
        assert_eq!(ts[4].tok, Tok::Lifetime("'static".into()));
    }

    #[test]
    fn truncated_literals_and_comments_report_the_opener() {
        for tail in ["\"x\\\"", "r##\"x\"#", "/* /* */"] {
            let input = format!("α\n β {tail}");
            let out = lex_full(&input);
            assert_eq!(out.errors.len(), 1);
            assert_eq!((out.errors[0].line, out.errors[0].col), (2, 4));
        }
    }

    #[test]
    fn all_utf8_prefixes_keep_exact_coordinates() {
        let corpus =
            "#![cfg(test)]\n/// α\n/*/*中*/ 🦀 */ br##\"β\"#\"## b\"\\\"\" b'\\'' 'a: r#type\nλ";
        for end in corpus.char_indices().map(|(i, _)| i).chain([corpus.len()]) {
            let prefix = &corpus[..end];
            let mut previous = 0;
            for t in lex_full(prefix).tokens {
                assert!(
                    previous <= t.start && t.start < t.end && prefix.get(t.start..t.end).is_some()
                );
                let before = &prefix[..t.start];
                assert_eq!(t.line, before.matches('\n').count() + 1);
                assert_eq!(
                    t.col,
                    before.rsplit('\n').next().unwrap().chars().count() + 1
                );
                previous = t.end;
            }
        }
    }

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
