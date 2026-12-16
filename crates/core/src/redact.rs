//! Best-effort removal of secrets from text before it leaves the machine.
//!
//! This is pattern matching, not understanding: it catches common credential shapes and
//! `name = value` assignments whose name says "secret". It cannot guarantee that nothing
//! sensitive gets through, and the consent screen says so.

use regex::Regex;
use std::sync::LazyLock;

/// What a removed secret is replaced with.
pub const MARKER: &str = "[已隐藏]";

struct Rule {
    re: Regex,
    /// Replacement template in `regex` syntax; `$1` etc. refer to capture groups.
    replacement: &'static str,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |pattern: &str, replacement: &'static str| Rule {
        re: Regex::new(pattern).expect("redaction pattern must compile"),
        replacement,
    };
    vec![
        // PEM private keys, including the body.
        rule(r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----", "[已隐藏]"),
        // user:password@ in URLs.
        rule(r"(?i)\b([a-z][a-z0-9+.-]*://)[^/\s:@]+:[^/\s:@]+@", "$1[已隐藏]@"),
        // Authorization headers and bearer tokens.
        rule(r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{16,}", "$1 [已隐藏]"),
        // Well-known token prefixes.
        rule(r"\bsk-[A-Za-z0-9_-]{16,}", "[已隐藏]"),
        rule(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}", "[已隐藏]"),
        rule(r"\bgithub_pat_[A-Za-z0-9_]{20,}", "[已隐藏]"),
        rule(r"\bglpat-[A-Za-z0-9_-]{16,}", "[已隐藏]"),
        rule(r"\bxox[abprs]-[A-Za-z0-9-]{10,}", "[已隐藏]"),
        rule(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", "[已隐藏]"),
        rule(r"\bAIza[0-9A-Za-z_-]{30,}", "[已隐藏]"),
        rule(r"\bhf_[A-Za-z0-9]{20,}", "[已隐藏]"),
        rule(r"\bnpm_[A-Za-z0-9]{30,}", "[已隐藏]"),
        // JSON Web Tokens.
        rule(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{6,}", "[已隐藏]"),
        // The same idea in Chinese prose: 密码是 xxx / 密码：xxx.
        rule(r"((?:密码|口令|密钥)\s*(?:[:：=]|是|为)\s*)[^\s，。；,;]{4,}", "$1[已隐藏]"),
    ]
});

/// `name = value` / `name: value` where the name says it is a secret. Group 1 is the name with
/// the separator (kept), group 2 the value.
static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b([A-Za-z0-9_.-]*(?:password|passwd|pwd|secret|token|api[_-]?key|apikey|access[_-]?key|private[_-]?key|credential)[A-Za-z0-9_.-]*["']?\s*[:=]\s*)("[^"\n]{4,}"|'[^'\n]{4,}'|[^\s"',;]{6,})"#,
    )
    .expect("assignment pattern must compile")
});

/// Values that are obviously not secrets: numbers (`max_tokens=100000`), booleans, placeholders
/// and something an earlier rule already hid.
fn is_harmless_value(value: &str) -> bool {
    let v = value.trim_matches(['"', '\'']);
    v.is_empty()
        || v.contains(MARKER)
        || v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '_')
        || matches!(v.to_ascii_lowercase().as_str(), "true" | "false" | "null" | "none" | "undefined" | "bearer" | "basic")
        || (v.starts_with("${") && v.ends_with('}'))
        || (v.starts_with('<') && v.ends_with('>'))
}

/// Replace secret-looking substrings with [`MARKER`]. Returns the cleaned text and how many
/// replacements were made.
pub fn redact(text: &str) -> (String, usize) {
    let mut current = text.to_string();
    let mut count = 0;
    for rule in RULES.iter() {
        let hits = rule.re.find_iter(&current).count();
        if hits > 0 {
            count += hits;
            current = rule.re.replace_all(&current, rule.replacement).into_owned();
        }
    }
    let mut assignments = 0;
    let replaced = ASSIGNMENT.replace_all(&current, |caps: &regex::Captures| {
        if is_harmless_value(&caps[2]) {
            caps[0].to_string()
        } else {
            assignments += 1;
            format!("{}{MARKER}", &caps[1])
        }
    });
    if assignments > 0 {
        current = replaced.into_owned();
        count += assignments;
    }
    (current, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(s: &str) -> String {
        redact(s).0
    }

    #[test]
    fn known_token_shapes_are_removed() {
        // The sample values below are made up for the test.
        for secret in [
            "sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz012345",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "github_pat_11ABCDEFG0abcdefghijkl_mnopqrstuvwxyz",
            "xoxb-1234567890-abcdefghij",
            "AKIAIOSFODNN7EXAMPLE",
            "AIzaSyA-abcdefghijklmnopqrstuvwxyz012345",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijk",
        ] {
            let text = format!("value is {secret} ok");
            let (out, n) = redact(&text);
            assert!(!out.contains(secret), "{secret} survived: {out}");
            assert!(n >= 1);
            assert!(out.starts_with("value is ") && out.ends_with(" ok"), "{out}");
        }
    }

    #[test]
    fn assignments_keep_the_name_and_hide_the_value() {
        assert_eq!(clean("DB_PASSWORD=hunter2hunter2"), "DB_PASSWORD=[已隐藏]");
        assert_eq!(clean("api_key: \"abcd-1234-efgh\""), "api_key: [已隐藏]");
        assert_eq!(clean("export OPENAI_API_KEY='abcdefgh12345678'"), "export OPENAI_API_KEY=[已隐藏]");
        assert_eq!(clean("\"client_secret\": \"s3cr3tvalue\""), "\"client_secret\": [已隐藏]");
        assert_eq!(clean("密码是 Abcd1234!，请保存"), "密码是 [已隐藏]，请保存");
    }

    #[test]
    fn url_credentials_and_bearer_tokens_are_hidden() {
        assert_eq!(clean("postgres://admin:p4ssw0rd@db.internal:5432/app"), "postgres://[已隐藏]@db.internal:5432/app");
        assert_eq!(clean("Authorization: Bearer abcdefghijklmnopqrstuvwxyz"), "Authorization: Bearer [已隐藏]");
    }

    #[test]
    fn private_key_blocks_are_removed_whole() {
        let text = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\nBBBB\n-----END OPENSSH PRIVATE KEY-----\nafter";
        assert_eq!(clean(text), "before\n[已隐藏]\nafter");
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in [
            "把订单导入改成断点续传，不能丢数据",
            "run `cargo test -p core` and check the token count is below 4096",
            "the keyboard shortcut is Ctrl+K",
            "see https://example.com/docs/auth for details",
            "author: Shakespeare, William",
            "max_tokens=100000 and top_secret_level: 3",
            "API_KEY=${API_KEY} password: <your-password>",
            "use_token: true",
        ] {
            let (out, n) = redact(text);
            assert_eq!(out, text);
            assert_eq!(n, 0);
        }
    }
}
