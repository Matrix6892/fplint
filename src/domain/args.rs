//! Разбор аргументов командной строки.

pub const HELP: &str = "\
fplint — clippy и собственные правила, одна строка на нарушение

Запуск: fplint [параметры] [пути…] [-- аргументы cargo clippy]

  --no-clippy    только собственные правила (миллисекунды, без компиляции)
  --pure ИМЯ     каталог или модуль с чистым кодом; можно повторять
                 (по умолчанию: domain, core)
  --chain N      сколько адаптеров допустимо в одной цепочке (по умолчанию: 4)
  --base REF     с чем сравнивать тесты через git diff (по умолчанию: HEAD)
  -h, --help     эта справка

Пути по умолчанию: текущий каталог. Код возврата: 0 — чисто, 1 — есть нарушения
или ошибки компиляции, 2 — анализатор не смог отработать.
Исключение из собственного правила: `// fplint: allow(правило): причина`.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub paths: Vec<String>,
    pub pure_names: Vec<String>,
    pub chain_limit: usize,
    pub base: String,
    pub run_clippy: bool,
    pub cargo_args: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Run(Config),
    Help,
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let mut paths: Vec<String> = Vec::new();
    let mut pure_names: Vec<String> = Vec::new();
    let mut chain_limit = 4;
    let mut base = "HEAD".to_string();
    let mut run_clippy = true;
    let mut cargo_args: Vec<String> = Vec::new();

    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value_of = |flag: &str| rest.next().cloned().ok_or(format!("после {flag} нужно значение"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "--no-clippy" => run_clippy = false,
            "--pure" => pure_names.push(value_of("--pure")?),
            "--base" => base = value_of("--base")?,
            "--chain" => {
                let text = value_of("--chain")?;
                chain_limit = text.parse().map_err(|_| format!("--chain: `{text}` не число"))?;
            }
            "--" => cargo_args = rest.by_ref().cloned().collect(),
            flag if flag.starts_with('-') => return Err(format!("неизвестный параметр `{flag}`; см. --help")),
            path => paths.push(path.to_string()),
        }
    }

    if paths.is_empty() {
        paths.push(".".to_string());
    }
    if pure_names.is_empty() {
        pure_names = vec!["domain".to_string(), "core".to_string()];
    }
    Ok(Command::Run(Config { paths, pure_names, chain_limit, base, run_clippy, cargo_args }))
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
        assert_eq!((config.chain_limit, config.base.as_str(), config.run_clippy), (4, "HEAD", true));
    }

    #[test]
    fn flags_paths_and_cargo_args() {
        let config = run(&["--no-clippy", "--pure", "rules", "--chain", "3", "crates/a", "--", "-p", "a"]);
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
