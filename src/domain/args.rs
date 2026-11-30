//! Разбор аргументов командной строки.

use super::config::Profile;

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Check,
    Doctor,
    Init,
    Verify,
    Stats(String),
    Seal(SealAction),
    Obligations,
    Map,
    Context(String),
    Graph(Option<String>),
}
#[derive(Debug, PartialEq, Eq)]
pub enum SealAction {
    Update,
    Check,
    Reopen(Box<ReopenRequest>),
}
#[derive(Debug, PartialEq, Eq)]
pub struct ReopenRequest {
    pub name: String,
    pub reason: String,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Format {
    Compact,
    Json,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    Changed,
    Staged,
}

pub const HELP: &str = "\
fplint — clippy и собственные правила, одна строка на нарушение

Запуск: fplint [check|doctor|init|seal|obligations|map|context|graph|verify|stats FILE] [параметры] [пути…] [-- аргументы cargo clippy]

  --no-clippy    только собственные правила (миллисекунды, без компиляции)
  --pure ИМЯ     каталог или модуль с чистым кодом; можно повторять
                 (по умолчанию: domain, core)
  --chain N      сколько адаптеров допустимо в одной цепочке (по умолчанию: 4)
  --base REF     с чем сравнивать тесты через git diff (по умолчанию: HEAD)
  --format compact|json   формат отчёта
  --profile standard|strict|autoregressive
  --budget N     бюджет вывода
  --changed | --staged     выбрать изменённые файлы
  --telemetry PATH         записать отчёт JSONL
  --full | --explain-config
  init --force   перезаписать конфигурацию
  seal [paths…] | seal --check | seal --reopen NAME --reason WHY
  map [paths…] [--format compact|json]
  context FILE:LINE [--budget N] [--format compact|json]
  graph [SYMBOL|FILE:LINE|PATH] [--budget N] [--full] [--format compact|json]
  obligations [paths…] [--format compact|json]
  verify [--mutate] [--counterfactual] [--jobs N]
  -h, --help     эта справка

Пути по умолчанию: текущий каталог. Код возврата: 0 — чисто, 1 — есть нарушения
или ошибки компиляции, 2 — анализатор не смог отработать.
Исключение из собственного правила: `// fplint: allow(правило): причина`.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Flag {
    Full,
    ExplainConfig,
    Force,
    Mutate,
    Counterfactual,
    ChainOverride,
    PureOverride,
    ExplicitPaths,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Config {
    pub action: Action,
    pub format: Format,
    pub profile: Option<Profile>,
    pub budget: Option<usize>,
    pub flags: std::collections::BTreeSet<Flag>,
    pub scope: Scope,
    pub telemetry: Option<String>,
    pub paths: Vec<String>,
    pub pure_names: Vec<String>,
    pub chain_limit: usize,
    pub base: String,
    pub jobs: Option<std::num::NonZeroU16>,
    pub run_clippy: bool,
    pub cargo_args: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
#[expect(clippy::large_enum_variant, reason = "the CLI constructs one command per process and owns its configuration inline")]
pub enum Command {
    Run(Config),
    Help,
}

fn seal_action(
    rest: &mut std::iter::Peekable<std::slice::Iter<'_, String>>,
) -> Result<SealAction, String> {
    let mut name = None;
    let mut reason = None;
    while let Some(flag) = rest.peek().map(|s| s.as_str()) {
        match flag {
            "--check" if name.is_none() && reason.is_none() => {
                rest.next();
                return Ok(SealAction::Check);
            }
            "--reopen" if name.is_none() => {
                rest.next();
                name = rest.next().cloned();
            }
            "--reason" if reason.is_none() => {
                rest.next();
                reason = rest.next().cloned();
            }
            _ => break,
        }
        if rest.peek().is_none() && (name.is_none() || reason.is_none()) {
            return Err("expected seal --reopen NAME --reason WHY".into());
        }
    }
    match (name, reason) {
        (None, None) => Ok(SealAction::Update),
        (Some(name), Some(reason)) if !name.trim().is_empty() && !reason.trim().is_empty() => {
            Ok(SealAction::Reopen(Box::new(ReopenRequest { name, reason })))
        }
        _ => Err("expected seal --reopen NAME --reason WHY".into()),
    }
}
fn action(rest: &mut std::iter::Peekable<std::slice::Iter<'_, String>>) -> Result<Action, String> {
    Ok(match rest.peek().map(|s| s.as_str()) {
        Some("map") => {
            rest.next();
            Action::Map
        }
        Some("context") => {
            rest.next();
            Action::Context(rest.next().ok_or("context requires FILE:LINE")?.clone())
        }
        Some("graph") => {
            rest.next();
            let has_target = rest.peek().is_some_and(|s| !s.starts_with('-'));
            let target = if has_target {
                rest.next().cloned()
            } else {
                None
            };
            Action::Graph(target)
        }
        Some("check") => {
            rest.next();
            Action::Check
        }
        Some("seal") => {
            rest.next();
            Action::Seal(seal_action(rest)?)
        }
        Some("obligations") => {
            rest.next();
            Action::Obligations
        }
        Some("doctor") => {
            rest.next();
            Action::Doctor
        }
        Some("init") => {
            rest.next();
            Action::Init
        }
        Some("verify") => {
            rest.next();
            Action::Verify
        }
        Some("stats") => {
            rest.next();
            Action::Stats(
                rest.next()
                    .ok_or("stats requires a telemetry file")?
                    .clone(),
            )
        }
        _ => Action::Check,
    })
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let mut paths: Vec<String> = Vec::new();
    let mut pure_names: Vec<String> = Vec::new();
    let mut chain_limit = 4;
    let mut jobs = None;
    let mut base = "HEAD".to_string();
    let mut run_clippy = true;
    let mut cargo_args: Vec<String> = Vec::new();

    let mut rest = args.iter().peekable();
    let action = action(&mut rest)?;
    let mut format = Format::Compact;
    let mut profile = None;
    let mut budget = None;
    let mut flags = std::collections::BTreeSet::new();
    let mut scope = Scope::All;
    let mut telemetry = None;

    while let Some(arg) = rest.next() {
        let mut value_of = |flag: &str| rest.next().cloned().ok_or(format!("после {flag} нужно значение"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--force" if action == Action::Init => {
                flags.insert(Flag::Force);
            }
            "--jobs" if action == Action::Verify => {
                jobs = Some(value_of("--jobs")?.parse().map_err(|_| "--jobs requires a positive integer")?);
            }
            "--counterfactual" if action == Action::Verify => {
                flags.insert(Flag::Counterfactual);
            }
            "--mutate" if action == Action::Verify => {
                flags.insert(Flag::Mutate);
            }
            "--full" => {
                flags.insert(Flag::Full);
            }
            "--explain-config" => {
                flags.insert(Flag::ExplainConfig);
            }
            "--changed" if scope == Scope::All => scope = Scope::Changed,
            "--staged" if scope == Scope::All => scope = Scope::Staged,
            "--format" => {
                format = match value_of("--format")?.as_str() {
                    "compact" => Format::Compact,
                    "json" => Format::Json,
                    other => return Err(format!("unknown format {other}")),
                }
            }
            "--profile" => profile = Some(Profile::parse(&value_of("--profile")?)?),
            "--budget" => budget = Some(value_of("--budget")?.parse().map_err(|_| "invalid --budget")?),
            "--telemetry" => telemetry = Some(value_of("--telemetry")?),
            "--no-clippy" => run_clippy = false,
            "--pure" => pure_names.push(value_of("--pure")?),
            "--base" => base = value_of("--base")?,
            "--chain" => {
                flags.insert(Flag::ChainOverride);
                let text = value_of("--chain")?;
                chain_limit = text.parse().map_err(|_| format!("--chain: `{text}` не число"))?;
            }
            "--" => cargo_args = rest.by_ref().cloned().collect(),
            flag if flag.starts_with('-') => {
                return Err(format!("неизвестный параметр `{flag}`; см. --help"))
            }
            path => paths.push(path.to_string()),
        }
    }

    if !paths.is_empty() && !matches!(action, Action::Check | Action::Verify | Action::Seal(SealAction::Update) | Action::Obligations | Action::Map) {
        return Err("unexpected path after subcommand".into());
    }
    if !paths.is_empty() {
        flags.insert(Flag::ExplicitPaths);
    }
    if !pure_names.is_empty() {
        flags.insert(Flag::PureOverride);
    }
    if paths.is_empty() {
        paths.push(".".to_string());
    }
    if pure_names.is_empty() {
        pure_names = vec!["domain".to_string(), "core".to_string()];
    }
    Ok(Command::Run(Config {
        action,
        format,
        profile,
        budget,
        flags,
        scope,
        telemetry,
        paths,
        pure_names,
        chain_limit,
        jobs,
        base,
        run_clippy,
        cargo_args,
    }))
}

pub fn apply_overrides(cli: &Config, s: &mut super::config::Settings) {
    use super::config::Origin;
    if let Some(p) = cli.profile {
        s.profile = p;
        s.provenance.insert("profile".into(), Origin::Cli);
    }
    if let Some(b) = cli.budget {
        s.token_budget = b;
        s.provenance.insert("token_budget".into(), Origin::Cli);
    }
    if cli.flags.contains(&Flag::ChainOverride) {
        s.chain_limit = cli.chain_limit;
        s.provenance.insert("chain_limit".into(), Origin::Cli);
    }
    if cli.flags.contains(&Flag::PureOverride) {
        s.pure.pure_dirs.clone_from(&cli.pure_names);
        s.provenance.insert("pure_dirs".into(), Origin::Cli);
    }
}

impl Config {
    pub fn diff_args(&self, options: &[&str], base: &str) -> Vec<String> {
        let mut args = vec!["diff".into()];
        args.extend(options.iter().map(|s| s.to_string()));
        if self.scope == Scope::Staged {
            args.push("--cached".into());
        }
        if self.scope != Scope::Staged || base != "HEAD" {
            args.push("--end-of-options".into());
            args.push(base.to_owned());
        }
        args.push("--".into());
        args.extend(self.paths.iter().cloned());
        args
    }
}

pub fn parse_os(args: impl Iterator<Item = std::ffi::OsString>) -> Result<Command, String> {
    let strings = args
        .map(|arg| arg.into_string().map_err(|_| "non-UTF-8 argument".to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    parse(&strings)
}

impl Config {
    pub fn scan_roots(
        &self,
        cwd: &std::path::Path,
        dirs: &[std::path::PathBuf],
        r: &mut super::report::Report,
    ) -> Vec<std::path::PathBuf> {
        let roots = if !self.flags.contains(&Flag::ExplicitPaths) && !dirs.is_empty() {
            dirs.to_owned()
        } else {
            self.paths.iter().map(|p| cwd.join(p)).collect()
        };
        if self.flags.contains(&Flag::ExplicitPaths) || dirs.is_empty() {
            r.coverage.scope_desc = self.paths.join(", ");
        }
        roots
    }
}

impl Config {
    pub fn settings(
        &self,
        src: Option<&str>,
        path: &std::path::Path,
    ) -> Result<super::config::Settings, String> {
        use super::config::Settings;
        let mut s = match src {
            Some(src) => Settings::parse(src, path)?,
            None => Settings::builtin(),
        };
        apply_overrides(self, &mut s);
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Config {
        let owned: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        match parse(&owned) {
            Ok(Command::Run(config)) => config,
            other => panic!("ожидался запуск, получено {other:?}"),
        }
    }

    #[test]
    fn defaults() {
        let config = run(&[]);
        assert_eq!(config.paths, vec!["."]);
        assert_eq!(config.pure_names, vec!["domain", "core"]);
        assert_eq!(
            (config.chain_limit, config.base.as_str(), config.run_clippy),
            (4, "HEAD", true)
        );
    }

    #[test]
    fn flags_paths_and_cargo_args() {
        let config = run(&[
            "--no-clippy",
            "--pure",
            "rules",
            "--chain",
            "3",
            "crates/a",
            "--",
            "-p",
            "a",
        ]);
        assert_eq!(config.paths, vec!["crates/a"]);
        assert_eq!(config.pure_names, vec!["rules"]);
        assert_eq!((config.chain_limit, config.run_clippy), (3, false));
        assert_eq!(config.cargo_args, vec!["-p", "a"]);
    }

    #[test]
    fn bad_input_is_an_error_not_a_default() {
        let owned = |args: &[&str]| args.iter().map(|a| (*a).to_string()).collect::<Vec<String>>();
        assert!(parse(&owned(&["--chain", "many"])).is_err());
        assert!(parse(&owned(&["--base"])).is_err());
        assert!(parse(&owned(&["--wat"])).is_err());
        assert_eq!(parse(&owned(&["src", "--help"])), Ok(Command::Help));
    }
}
