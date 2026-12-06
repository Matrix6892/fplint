//! The supported fplint.toml schema and the Clippy policy audited by doctor.
use super::report::{Finding, Severity};
use std::{collections::BTreeMap, path::PathBuf};

pub const CLIPPY_TOML_TEMPLATE: &str = include_str!("../../clippy.toml");
pub const CONFIG_TEMPLATE: &str = r#"profile = "autoregressive"
exclude = []
pure_dirs = ["domain", "core"]
pure_crates = ["domain", "core"]
forbidden_io_crates = ["tokio", "reqwest", "hyper", "ureq", "sqlx", "rusqlite", "diesel", "rand", "getrandom", "quinn", "mio", "socket2", "async_std", "smol", "axum", "tempfile", "fastrand"]
chain_limit = 4
token_budget = 160

[rules]
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    Standard,
    Strict,
    Autoregressive,
}
impl Profile {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "standard" => Ok(Self::Standard),
            "strict" => Ok(Self::Strict),
            "autoregressive" => Ok(Self::Autoregressive),
            _ => Err(format!("unknown profile {s}")),
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Origin {
    Builtin,
    File(PathBuf),
    Cli,
}

#[derive(Debug, Default)]
pub struct PureConfig {
    pub pure_dirs: Vec<String>,
    pub pure_crates: Vec<String>,
    pub forbidden_io_crates: Vec<String>,
    pub pure_crate_allowlist: Option<Vec<String>>,
}

// fplint: allow(public-validated-field): Settings fields are intentionally mutable after TOML parsing so CLI overrides can overlay them
#[derive(Debug)]
pub struct Settings {
    pub profile: Profile,
    pub pure: PureConfig,
    pub exclude: Vec<String>,
    pub chain_limit: usize,
    pub token_budget: usize,
    pub review_block_test_edits: Vec<String>,
    pub rules: BTreeMap<String, Option<Severity>>,
    pub provenance: BTreeMap<String, Origin>,
}

impl Settings {
    pub fn builtin() -> Self {
        let names = |values: &[&str]| values.iter().map(|s| s.to_string()).collect();
        let keys = [
            "profile",
            "exclude",
            "pure_dirs",
            "pure_crates",
            "forbidden_io_crates",
            "chain_limit",
            "token_budget",
            "review_block_test_edits",
        ];
        Self {
            profile: Profile::Autoregressive,
            exclude: Vec::new(),
            pure: PureConfig {
                pure_dirs: names(&["domain", "core"]),
                pure_crates: names(&["domain", "core"]),
                forbidden_io_crates: names(super::rules::DEFAULT_IO_CRATES),
                pure_crate_allowlist: None,
            },
            chain_limit: 4,
            token_budget: 160,
            review_block_test_edits: Vec::new(),
            rules: BTreeMap::new(),
            provenance: keys
                .into_iter()
                .map(|k| (k.to_owned(), Origin::Builtin))
                .collect(),
        }
    }

    pub fn options(&self) -> super::rules::Options {
        super::rules::Options {
            pure_names: self.pure.pure_dirs.clone(),
            chain_limit: self.chain_limit,
            forbidden_io_crates: self.pure.forbidden_io_crates.clone(),
        }
    }

    pub fn explanation(&self) -> String {
        let mut lines = Vec::new();
        for (key, source) in &self.provenance {
            let value = match key.as_str() {
                "profile" => format!("{:?}", self.profile).to_lowercase(),
                "exclude" => format!("{:?}", self.exclude),
                "pure_dirs" => format!("{:?}", self.pure.pure_dirs),
                "pure_crates" => format!("{:?}", self.pure.pure_crates),
                "pure_crate_allowlist" => format!("{:?}", self.pure.pure_crate_allowlist),
                "forbidden_io_crates" => format!("{:?}", self.pure.forbidden_io_crates),
                "token_budget" => self.token_budget.to_string(),
                "chain_limit" => self.chain_limit.to_string(),
                "review_block_test_edits" => format!("{:?}", self.review_block_test_edits),
                name => self
                    .rules
                    .get(name.strip_prefix("rules.").unwrap_or(name))
                    .copied()
                    .flatten()
                    .map(Severity::label)
                    .unwrap_or("off")
                    .into(),
            };
            lines.push(format!("{key} = {value} ({source:?})"));
        }
        lines.join("\n")
    }

    pub fn apply_rules(&self, findings: &mut Vec<Finding>) {
        findings.retain_mut(|f| match self.rules.get(&f.rule) {
            _ if matches!(f.rule.as_str(), "syntax-error" | "survived-mutant" | "failed-to-fail-on-base") => true,
            None if self.profile == Profile::Autoregressive && f.rule == "struct-lifetime" => false,
            None if f.rule == "long-chain" => self.profile == Profile::Strict,
            None => true,
            Some(None) => false,
            Some(Some(level)) => {
                f.severity = *level;
                true
            }
        });
    }

    pub fn parse(content: &str, path: &std::path::Path) -> Result<Self, String> {
        let mut config = Self::builtin();
        for (key, value) in document(content)? {
            if let Some(name) = key.strip_prefix("rules.") {
                let level = match value.string()? {
                    "off" => None,
                    "advice" => Some(Severity::Advice),
                    "warn" => Some(Severity::Warn),
                    "error" => Some(Severity::Error),
                    other => return Err(format!("invalid severity {other}")),
                };
                config.rules.insert(name.into(), level);
            } else {
                match key.as_str() {
                    "profile" => config.profile = Profile::parse(value.string()?)?,
                    "exclude" => config.exclude = value.strings()?,
                    "pure_dirs" => config.pure.pure_dirs = value.strings()?,
                    "pure_crates" => config.pure.pure_crates = value.strings()?,
                    "pure_crate_allowlist" => config.pure.pure_crate_allowlist = Some(value.strings()?),
                    "forbidden_io_crates" => config.pure.forbidden_io_crates = value.strings()?,
                    "chain_limit" => config.chain_limit = value.integer()?,
                    "token_budget" => config.token_budget = value.integer()?,
                    "review_block_test_edits" => {
                        let kinds = value.strings()?;
                        for k in &kinds {
                            super::review::parse_test_edit_kind(k)?;
                        }
                        config.review_block_test_edits = kinds;
                    }
                    _ => return Err(format!("unknown fplint setting {key}")),
                }
            }
            config.provenance.insert(key, Origin::File(path.to_owned()));
        }
        Ok(config)
    }
}

#[derive(Debug)]
enum Value {
    Text(String),
    Bare(String),
    Array(Vec<Value>),
    Table(BTreeMap<String, Value>),
}
impl Value {
    fn string(&self) -> Result<&str, String> {
        match self {
            Self::Text(s) => Ok(s),
            Self::Bare(_) | Self::Table(_) | Self::Array(_) => Err("expected quoted string".into()),
        }
    }
    fn strings(&self) -> Result<Vec<String>, String> {
        match self {
            Self::Array(a) => a.iter().map(|v| Ok(v.string()?.to_owned())).collect(),
            Self::Text(_) | Self::Table(_) | Self::Bare(_) => Err("expected array".into()),
        }
    }
    fn integer(&self) -> Result<usize, String> {
        match self {
            Self::Bare(s) => s.parse().map_err(|_| format!("expected integer, got {s}")),
            Self::Text(_) | Self::Table(_) | Self::Array(_) => Err("expected integer".into()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Text(String),
    Word(String),
    Mark(char),
}
fn tokenize(src: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut chars = src.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '#' => while chars.next_if(|c| *c != '\n').is_some() {},
            '\n' | '[' | ']' | '{' | '}' | '=' | ',' => tokens.push(Token::Mark(ch)),
            ' ' | '\t' | '\r' => {}
            '"' | '\'' => {
                let mut value = String::new();
                loop {
                    let c = chars.next().ok_or("unterminated TOML string")?;
                    if c == ch {
                        break;
                    }
                    if c == '\n' {
                        return Err("newline in TOML string".into());
                    }
                    if c == '\\' && ch == '"' {
                        value.push(match chars.next() {
                            Some('n') => '\n',
                            Some('t') => '\t',
                            Some('r') => '\r',
                            Some('\\') => '\\',
                            Some('"') => '"',
                            _ => return Err("invalid TOML escape".into()),
                        });
                    } else {
                        value.push(c);
                    }
                }
                tokens.push(Token::Text(value));
            }
            _ => {
                let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
                if !word(ch) {
                    return Err(format!("unexpected TOML character {ch}"));
                }
                let mut s = ch.to_string();
                while let Some(c) = chars.next_if(|c| word(*c)) {
                    s.push(c);
                }
                tokens.push(Token::Word(s));
            }
        }
    }
    Ok(tokens)
}

type Tokens = std::iter::Peekable<std::vec::IntoIter<Token>>;
fn mark(tokens: &mut Tokens, ch: char) -> bool {
    tokens.next_if_eq(&Token::Mark(ch)).is_some()
}
fn need(tokens: &mut Tokens, ch: char) -> Result<(), String> {
    if mark(tokens, ch) {
        Ok(())
    } else {
        Err(format!("expected {ch}"))
    }
}
fn key(tokens: &mut Tokens) -> Result<String, String> {
    match tokens.next() {
        Some(Token::Text(k) | Token::Word(k)) => Ok(k),
        _ => Err("expected TOML key".into()),
    }
}
fn insert(table: &mut BTreeMap<String, Value>, k: String, v: Value) -> Result<(), String> {
    if table.insert(k.clone(), v).is_some() {
        Err(format!("duplicate key {k}"))
    } else {
        Ok(())
    }
}

fn read_value(tokens: &mut Tokens, depth: usize) -> Result<Value, String> {
    if depth > 32 {
        return Err("TOML nesting limit".into());
    }
    match tokens.next() {
        Some(Token::Text(s)) => Ok(Value::Text(s)),
        Some(Token::Word(s)) => Ok(Value::Bare(s)),
        Some(Token::Mark('[')) => {
            let mut a = Vec::new();
            loop {
                while mark(tokens, '\n') {}
                if mark(tokens, ']') {
                    break;
                }
                a.push(read_value(tokens, depth + 1)?);
                while mark(tokens, '\n') {}
                if !mark(tokens, ',') {
                    need(tokens, ']')?;
                    break;
                }
            }
            Ok(Value::Array(a))
        }
        Some(Token::Mark('{')) => {
            let mut t = BTreeMap::new();
            while !mark(tokens, '}') {
                let k = key(tokens)?;
                need(tokens, '=')?;
                insert(&mut t, k, read_value(tokens, depth + 1)?)?;
                if !mark(tokens, ',') {
                    need(tokens, '}')?;
                    break;
                }
            }
            Ok(Value::Table(t))
        }
        _ => Err("expected TOML value".into()),
    }
}

fn document(src: &str) -> Result<BTreeMap<String, Value>, String> {
    let mut tokens = tokenize(src)?.into_iter().peekable();
    let mut result = BTreeMap::new();
    let mut prefix = String::new();
    while tokens.peek().is_some() {
        if mark(&mut tokens, '\n') {
            continue;
        }
        if mark(&mut tokens, '[') {
            let table = key(&mut tokens)?;
            if table != "rules" || !prefix.is_empty() {
                return Err(format!("unsupported or repeated table {table}"));
            }
            prefix = format!("{table}.");
            need(&mut tokens, ']')?;
        } else {
            let k = key(&mut tokens)?;
            need(&mut tokens, '=')?;
            insert(&mut result, format!("{prefix}{k}"), read_value(&mut tokens, 0)?)?;
        }
        if tokens.peek().is_some() {
            need(&mut tokens, '\n')?;
        }
    }
    Ok(result)
}

pub(crate) fn clippy_toml_has_entry(
    src: &str,
    setting: &str,
    path: &str,
) -> Result<bool, String> {
    let table = document(src)?;
    Ok(match table.get(setting) {
        Some(Value::Array(a)) => a.iter().any(|v| {
            let name = match v {
                Value::Table(t) => t.get("path").and_then(|p| p.string().ok()),
                Value::Text(_) | Value::Bare(_) | Value::Array(_) => v.string().ok(),
            };
            name == Some(path)
        }),
        _ => false,
    })
}

pub struct DoctorIssue(pub String);
pub fn audit_clippy_toml(content: Option<&str>) -> Vec<DoctorIssue> {
    let Some(src) = content else {
        return vec![DoctorIssue("missing clippy.toml".into())];
    };
    let required = [
        ("disallowed-types", "std::cell::RefCell"),
        ("disallowed-methods", "core::result::Result::unwrap_or_default"),
    ];
    let mut issues = Vec::new();
    for (setting, path) in required {
        match clippy_toml_has_entry(src, setting, path) {
            Ok(true) => {}
            Ok(false) => issues.push(DoctorIssue(format!("clippy.toml: {setting} missing {path}"))),
            Err(e) => return vec![DoctorIssue(format!("clippy.toml: {e}"))],
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audit_requires_active_paths() {
        assert!(audit_clippy_toml(Some(CLIPPY_TOML_TEMPLATE)).is_empty());
        assert_eq!(
            audit_clippy_toml(Some(
                "# std::cell::RefCell\ndisallowed-types=[{reason='std::cell::RefCell',path='x'}]"
            ))
            .len(),
            2
        );
    }
    #[test]
    fn config_validates_and_tracks_sources() {
        let s = Settings::parse(
            "chain_limit=2\npure_dirs=[\n'foo', #c\n]\n[rules]\nx='warn'",
            std::path::Path::new("settings"),
        )
        .unwrap();
        assert_eq!(s.chain_limit, 2);
        assert_eq!(s.pure.pure_dirs, ["foo"]);
        assert_eq!(s.rules["x"], Some(Severity::Warn));
        assert!(matches!(s.provenance["profile"], Origin::Builtin));
        for bad in [
            "chain_limit=-1",
            "unknown=3",
            "profile='other'",
            "chain_limit=3\nchain_limit=4",
        ] {
            assert!(Settings::parse(bad, std::path::Path::new("settings")).is_err());
        }
    }
}
