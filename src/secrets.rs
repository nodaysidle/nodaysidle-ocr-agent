//! Local, instant detection of credentials in recognised text.
//!
//! A hit makes the clipboard copy `--sensitive` (clipboard managers skip it in
//! history), hides the text from the notification preview, and names the kind
//! of secret in the notification. Nothing leaves the machine for this check.

/// Token prefixes of well-known credential formats: (prefix, minimum total length, name).
const PREFIXES: &[(&str, usize, &str)] = &[
    ("sk-ant-", 40, "Anthropic API key"),
    ("sk-proj-", 40, "OpenAI API key"),
    ("sk-", 32, "API secret key"),
    ("ghp_", 40, "GitHub token"),
    ("gho_", 40, "GitHub token"),
    ("ghu_", 40, "GitHub token"),
    ("ghs_", 40, "GitHub token"),
    ("ghr_", 40, "GitHub token"),
    ("github_pat_", 60, "GitHub token"),
    ("glpat-", 26, "GitLab token"),
    ("xoxb-", 24, "Slack token"),
    ("xoxp-", 24, "Slack token"),
    ("xoxa-", 24, "Slack token"),
    ("xoxs-", 24, "Slack token"),
    ("AKIA", 20, "AWS access key"),
    ("ASIA", 20, "AWS access key"),
    ("AIza", 39, "Google API key"),
    ("sk_live_", 24, "Stripe secret key"),
    ("sk_test_", 24, "Stripe secret key"),
    ("rk_live_", 24, "Stripe secret key"),
    ("npm_", 40, "npm token"),
    ("hf_", 34, "Hugging Face token"),
    ("pypi-", 50, "PyPI token"),
];

/// Words that, followed by `=` or `:` and a long value (or as a `--flag VALUE`), name a secret.
const KEY_WORDS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "access_key",
    "private_key",
    "client_secret",
    "secret_key",
    "secret_key_base",
    "signing_key",
    "encryption_key",
    "master_key",
];

fn token_chars(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '+' | '=')
}

fn is_jwt(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    parts.len() == 3
        && parts[0].starts_with("eyJ")
        && parts[1].starts_with("eyJ")
        && parts.iter().all(|p| p.len() >= 8)
}

fn prefixed_secret(token: &str) -> Option<&'static str> {
    let token = token.trim_end_matches(['.', ',', ';', ')']);
    for (prefix, min_len, name) in PREFIXES {
        if let Some(rest) = token.strip_prefix(prefix) {
            let body_ok = rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            let has_digit = rest.chars().any(|c| c.is_ascii_digit());
            if token.len() >= *min_len && body_ok && has_digit {
                return Some(name);
            }
        }
    }
    None
}

fn token_like(token: &str, min_with_digit: usize) -> bool {
    if token.len() >= 24 {
        return true;
    }
    token.len() >= min_with_digit && token.chars().any(|c| c.is_ascii_digit())
}

fn assigned_secret(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    KEY_WORDS.iter().any(|key| {
        lower.match_indices(key).any(|(at, _)| {
            let end = at + key.len();
            if lower[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return false;
            }
            let after = lower[end..].trim_start_matches(QUOTES);
            // `--password VALUE`: a command-line flag takes its value after a space.
            let flag_value =
                (lower[..at].ends_with("--") && lower[end..].starts_with(' ')).then_some(after);
            let Some(value) = after
                .strip_prefix(":=")
                .or_else(|| after.strip_prefix(['=', ':']))
                .or(flag_value)
            else {
                return false;
            };
            let value = value.trim_start_matches(QUOTES);
            // A named password is a secret whatever its shape; other key words need a token-like value.
            if key.starts_with("pass") {
                let value = value.split(QUOTES).next().unwrap_or("");
                let strong = value.chars().any(|c| c.is_ascii_digit()) || value.len() >= 12;
                return value.len() >= 6 && strong && !value.contains(['(', '<', '{', '$']);
            }
            let token: String = value.chars().take_while(|c| token_chars(*c)).collect();
            token_like(&token, 12)
        })
    })
}

/// Quotes as typed and as Tesseract returns them, plus the space around them.
const QUOTES: &[char] = &[
    '"', '\'', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}', ' ',
];

/// `scheme://user:password@host`, tolerating the space OCR puts after the colon.
fn url_credentials(line: &str) -> bool {
    line.match_indices("//").any(|(at, _)| {
        if !line[..at].trim_end().ends_with(':') {
            return false;
        }
        let authority = line[at + 2..].split(['/', ' ']).next().unwrap_or("");
        authority
            .rsplit_once('@')
            .and_then(|(userinfo, _)| userinfo.split_once(':'))
            .is_some_and(|(_, password)| !password.is_empty())
    })
}

fn bearer_token(line: &str) -> bool {
    line.to_ascii_lowercase()
        .split_once("bearer ")
        .is_some_and(|(_, rest)| {
            let token: String = rest
                .trim_start()
                .chars()
                .take_while(|c| token_chars(*c))
                .collect();
            token_like(&token, 20)
        })
}

/// Name the first likely credential in `text`, if any.
pub fn detect(text: &str) -> Option<&'static str> {
    // OCR may merge the dashes into an em dash, so match the words alone.
    if text.contains("PRIVATE KEY") && text.contains("BEGIN") {
        return Some("private key");
    }
    // Credential formats use [A-Za-z0-9_.-] only, so `=`, `:`, quotes and slashes split them
    // from what surrounds them (`GITHUB_TOKEN=ghp_...`, `"sk-..."`).
    let is_key_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    for token in text
        .split(|c: char| !is_key_char(c))
        .filter(|t| t.len() >= 20)
    {
        if let Some(name) = prefixed_secret(token) {
            return Some(name);
        }
        if is_jwt(token) {
            return Some("JWT");
        }
    }
    text.lines()
        .any(|l| assigned_secret(l) || url_credentials(l) || bearer_token(l))
        .then_some("credential assignment")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_well_known_token_formats() {
        let cases = [
            ("export GITHUB_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8", "GitHub token"),
            ("key: AKIAIOSFODNN7EXAMPL3", "AWS access key"),
            ("ANTHROPIC_API_KEY=sk-ant-api03-Zx9yW8vU7tS6rQ5pO4nM3lK2jI1hG0fE", "Anthropic API key"),
            ("-----BEGIN OPENSSH PRIVATE KEY-----", "private key"),
            ("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U", "JWT"),
            ("slack xoxb-1234567890-abcdefghij", "Slack token"),
        ];
        for (text, name) in cases {
            assert_eq!(detect(text), Some(name), "{text}");
        }
    }

    #[test]
    fn finds_assignments_with_long_values() {
        assert_eq!(
            detect("DB_PASSWORD = \"hunter2hunter2x9\""),
            Some("credential assignment")
        );
        assert_eq!(
            detect("client_secret: 9f8e7d6c5b4a3f2e1d0c"),
            Some("credential assignment")
        );
        assert_eq!(
            detect("password := \"hunter2hunter2\""),
            Some("credential assignment")
        );
        assert_eq!(
            detect("token = abcdefghijklmnopqrstuvwx"),
            Some("credential assignment")
        );
        assert_eq!(
            detect("Authorization: Bearer abcdefghijklmnopqrstuvwxyz"),
            Some("credential assignment")
        );
    }

    #[test]
    fn ignores_ordinary_code_and_prose() {
        for text in [
            "let token = lexer.next_token();",
            "password: <redacted>",
            "Set the API key in settings, then restart.",
            "fn main() { println!(\"sk-\"); }",
            "The task-runner-skeleton-template is ready",
            "ghp_short",
            "AKIA is the prefix for AWS keys",
            "secretary: 1234567890123",
        ] {
            assert_eq!(detect(text), None, "{text}");
        }
    }
}
