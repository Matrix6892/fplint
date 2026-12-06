//! Разбор аргументов командной строки.

use super::config::Profile;

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Check,
    Doctor,
    Init,
    Verify,
    Review(Option<String>),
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
fplint — проверка патчей в Rust-проектах

Проверка патча (из Git-репозитория, без init):
  fplint review HEAD                         рабочее дерево относительно HEAD
  fplint review BASE..HEAD                   два коммита
  fplint review --merge-base REF             от общей базы до HEAD
  Опции review: --staged, --require-regression, --block-test-edit KIND,
                --test-input PATH, --format compact|json

Проверки и навигация:
  fplint check [пути…] [-- аргументы cargo clippy]
  fplint map [пути…]
  fplint graph [SYMBOL|FILE:LINE|PATH]
  fplint context FILE:LINE

Параметры:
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
Дополнительные инструменты:
  init [--boundaries] [--force]    установить конфигурацию проекта (и границы чистоты)
  doctor [-- аргументы cargo]      проверить конфигурацию, границы чистоты и инструменты
  stats FILE        прочитать журнал телеметрии
  seal [paths…] | seal --check | seal --reopen NAME --reason WHY
  obligations [paths…] [--format compact|json]
  verify [--mutate] [--counterfactual] [--jobs N]
  -h, --help     эта справка

Пути по умолчанию: текущий каталог. Код возврата: 0 — нет блокирующих находок, 1 — есть нарушения
или ошибки компиляции, 2 — анализатор не смог отработать.
Исключение из собственного правила: `// fplint: allow(правило): причина`.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Flag {
    Full,
    ExplainConfig,
    Force,
    Boundaries,
    Mutate,
    Counterfactual,
    RequireRegression,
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
    pub merge_base: Option<String>,
    pub block_test_edits: Vec<String>,
    pub test_inputs: Vec<String>,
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
        Some("review") => {
            rest.next();
            let has_spec = rest.peek().is_some_and(|s| !s.starts_with('-'));
            let spec = if has_spec {
                rest.next().cloned()
            } else {
                None
            };
            Action::Review(spec)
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

impl Config {
    fn defaults(action: Action) -> Self {
        Self {
            action,
            format: Format::Compact,
            profile: None,
            budget: None,
            flags: std::collections::BTreeSet::new(),
            scope: Scope::All,
            telemetry: None,
            paths: Vec::new(),
            pure_names: Vec::new(),
            chain_limit: 4,
            base: "HEAD".to_string(),
            merge_base: None,
            block_test_edits: Vec::new(),
            test_inputs: Vec::new(),
            jobs: None,
            run_clippy: true,
            cargo_args: Vec::new(),
        }
    }
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let mut rest = args.iter().peekable();
    let mut cfg = Config::defaults(action(&mut rest)?);

    while let Some(arg) = rest.next() {
        let mut value_of = |flag: &str| {
            rest.next()
                .cloned()
                .ok_or_else(|| format!("после {flag} нужно значение"))
        };
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--force" if cfg.action == Action::Init => {
                cfg.flags.insert(Flag::Force);
            }
            "--boundaries" if cfg.action == Action::Init => {
                cfg.flags.insert(Flag::Boundaries);
            }
            "--jobs" if cfg.action == Action::Verify => {
                let raw = value_of("--jobs")?;
                cfg.jobs = Some(raw.parse().map_err(|_| "--jobs requires a positive integer")?);
            }
            "--counterfactual" if cfg.action == Action::Verify => {
                cfg.flags.insert(Flag::Counterfactual);
            }
            "--mutate" if cfg.action == Action::Verify => {
                cfg.flags.insert(Flag::Mutate);
            }
            "--require-regression" if matches!(cfg.action, Action::Review(_)) => {
                cfg.flags.insert(Flag::RequireRegression);
            }
            "--merge-base" if matches!(cfg.action, Action::Review(_)) => {
                cfg.merge_base = Some(value_of("--merge-base")?);
            }
            "--block-test-edit" if matches!(cfg.action, Action::Review(_)) => {
                let kind = value_of("--block-test-edit")?;
                super::review::parse_test_edit_kind(&kind)?;
                cfg.block_test_edits.push(kind);
            }
            "--test-input" if matches!(cfg.action, Action::Review(_)) => {
                cfg.test_inputs.push(value_of("--test-input")?);
            }
            "--full" => {
                cfg.flags.insert(Flag::Full);
            }
            "--explain-config" => {
                cfg.flags.insert(Flag::ExplainConfig);
            }
            "--changed" if cfg.scope == Scope::All => cfg.scope = Scope::Changed,
            "--staged" if cfg.scope == Scope::All => cfg.scope = Scope::Staged,
            "--format" => cfg.format = parse_format(&value_of("--format")?)?,
            "--profile" => cfg.profile = Some(Profile::parse(&value_of("--profile")?)?),
            "--budget" => {
                cfg.budget = Some(value_of("--budget")?.parse().map_err(|_| "invalid --budget")?);
            }
            "--telemetry" => cfg.telemetry = Some(value_of("--telemetry")?),
            "--no-clippy" => cfg.run_clippy = false,
            "--pure" => cfg.pure_names.push(value_of("--pure")?),
            "--base" => cfg.base = value_of("--base")?,
            "--chain" => {
                cfg.flags.insert(Flag::ChainOverride);
                let text = value_of("--chain")?;
                cfg.chain_limit = text
                    .parse()
                    .map_err(|_| format!("--chain: `{text}` не число"))?;
            }
            "--" => cfg.cargo_args = rest.by_ref().cloned().collect(),
            flag if flag.starts_with('-') => {
                return Err(format!("неизвестный параметр `{flag}`; см. --help"))
            }
            path => cfg.paths.push(path.to_string()),
        }
    }

    finalize_config(&mut cfg)?;
    Ok(Command::Run(cfg))
}

fn parse_format(raw: &str) -> Result<Format, String> {
    match raw {
        "compact" => Ok(Format::Compact),
        "json" => Ok(Format::Json),
        other => Err(format!("unknown format {other}")),
    }
}

fn finalize_config(cfg: &mut Config) -> Result<(), String> {
    if matches!(cfg.action, Action::Review(None)) && cfg.paths.len() == 1 {
        if let Some(spec) = cfg.paths.pop() {
            cfg.action = Action::Review(Some(spec));
        }
    }
    if matches!(cfg.action, Action::Review(Some(_))) && cfg.merge_base.is_some() {
        return Err("cannot combine positional review ref with --merge-base".into());
    }
    if matches!(cfg.action, Action::Review(Some(ref s)) if s.contains(".."))
        && cfg.scope == Scope::Staged
    {
        return Err("cannot combine --staged with a commit range".into());
    }
    if cfg.merge_base.is_some() && cfg.scope == Scope::Staged {
        return Err("cannot combine --staged with --merge-base".into());
    }
    validate_paths(&cfg.action, &cfg.paths)?;
    if !cfg.paths.is_empty() {
        cfg.flags.insert(Flag::ExplicitPaths);
    }
    if !cfg.pure_names.is_empty() {
        cfg.flags.insert(Flag::PureOverride);
    }
    if cfg.paths.is_empty() {
        cfg.paths.push(".".to_string());
    }
    if cfg.pure_names.is_empty() {
        cfg.pure_names = vec!["domain".to_string(), "core".to_string()];
    }
    Ok(())
}

fn validate_paths(action: &Action, paths: &[String]) -> Result<(), String> {
    if !paths.is_empty()
        && !matches!(
            action,
            Action::Check
                | Action::Verify
                | Action::Seal(SealAction::Update)
                | Action::Obligations
                | Action::Map
        )
    {
        return Err("unexpected path after subcommand".into());
    }
    Ok(())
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

    #[test]
    fn review_flags_and_conflict_validation() {
        let owned = |args: &[&str]| args.iter().map(|a| (*a).to_string()).collect::<Vec<String>>();
        let cfg = run(&[
            "review",
            "--format",
            "json",
            "--require-regression",
            "--block-test-edit",
            "ChangedAssertion",
            "--test-input",
            "testdata/cases.json",
            "main..fix",
        ]);
        assert_eq!(cfg.action, Action::Review(Some("main..fix".into())));
        assert_eq!(cfg.format, Format::Json);
        assert!(cfg.flags.contains(&Flag::RequireRegression));
        assert_eq!(cfg.block_test_edits, vec!["ChangedAssertion"]);
        assert_eq!(cfg.test_inputs, vec!["testdata/cases.json"]);

        let mb = run(&["review", "--merge-base", "main"]);
        assert_eq!(mb.action, Action::Review(None));
        assert_eq!(mb.merge_base.as_deref(), Some("main"));

        assert!(parse(&owned(&["review", "HEAD", "--merge-base", "main"])).is_err());
        assert!(parse(&owned(&["review", "--merge-base", "main", "HEAD"])).is_err());
        assert!(parse(&owned(&["review", "--staged", "main..fix"])).is_err());
        assert!(parse(&owned(&["review", "--staged", "--merge-base", "main"])).is_err());
        assert!(parse(&owned(&["review", "--block-test-edit", "NotAKind"])).is_err());

        let init_b = run(&["init", "--boundaries", "--force"]);
        assert_eq!(init_b.action, Action::Init);
        assert!(init_b.flags.contains(&Flag::Boundaries));
        assert!(init_b.flags.contains(&Flag::Force));
        assert!(parse(&owned(&["check", "--boundaries"])).is_err());
    }
}
