//! Command-line arguments. The two programs take a subcommand and a handful of options, so
//! this is a few lines instead of a dependency.

use std::collections::HashMap;

/// Options that take a value. Everything else starting with `--` is a switch.
const VALUE_OPTIONS: &[&str] = &["--data-dir", "--program-dir", "--codex", "--codex-home", "--hooks"];

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    pub command: Option<String>,
    options: HashMap<String, Option<String>>,
    pub positional: Vec<String>,
}

impl Args {
    /// Parse everything after the program name.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
        let mut parsed = Args::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            if let Some((name, value)) = arg.split_once('=').filter(|(n, _)| VALUE_OPTIONS.contains(n)) {
                parsed.options.insert(name.to_string(), Some(value.to_string()));
            } else if VALUE_OPTIONS.contains(&arg.as_str()) {
                let value = iter.next().ok_or_else(|| format!("{arg} 后面需要一个值"))?;
                parsed.options.insert(arg, Some(value));
            } else if arg.starts_with("--") {
                parsed.options.insert(arg, None);
            } else if parsed.command.is_none() {
                parsed.command = Some(arg);
            } else {
                parsed.positional.push(arg);
            }
        }
        Ok(parsed)
    }

    pub fn has(&self, switch: &str) -> bool {
        self.options.contains_key(switch)
    }

    pub fn value(&self, option: &str) -> Option<&str> {
        self.options.get(option).and_then(|v| v.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Args, String> {
        Args::parse(line.split_whitespace().map(str::to_string))
    }

    #[test]
    fn subcommand_options_and_switches() {
        let args = parse("install --data-dir /tmp/x --codex=/opt/codex --no-register extra").unwrap();
        assert_eq!(args.command.as_deref(), Some("install"));
        assert_eq!(args.value("--data-dir"), Some("/tmp/x"));
        assert_eq!(args.value("--codex"), Some("/opt/codex"));
        assert!(args.has("--no-register") && !args.has("--purge"));
        assert_eq!(args.positional, ["extra"]);
        // Options may come before the subcommand.
        assert_eq!(parse("--data-dir d worker").unwrap().command.as_deref(), Some("worker"));
    }

    #[test]
    fn a_value_option_without_a_value_is_an_error() {
        assert!(parse("mcp --data-dir").unwrap_err().contains("--data-dir"));
        assert_eq!(parse("").unwrap(), Args::default());
    }
}
