//! Optional Liquid d1.2 content classifier (on when `LIQUID_API_KEY` is set, off with `--no-ai`).
//!
//! The API key and the recognised text reach curl through a config on stdin
//! (`curl -K -`), never on the command line, where any local user could read
//! them in /proc. The caller copies the local result first and skips this call
//! when a secret was found locally, so latency never blocks the clipboard and
//! credentials are not sent out for classification.

use crate::formatter::ContentKind;
use crate::proc::cmd;
use serde_json::{json, Value};

pub const LIQUID_DECISIONS_URL: &str = "https://api.liquid.ai/decisions/v1/systemone";
pub const LIQUID_MODEL: &str = "d1.2";
/// Whole-request budget. Measured round trip on 2026-12-08: about 1.35 s.
pub const BUDGET_MS: u64 = 2500;
const MAX_CHARS: usize = 6000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiquidClassification {
    /// `None` when Liquid is unsure of the kind: keep the local formatting.
    pub kind: Option<ContentKind>,
    pub contains_secret: bool,
}

fn map_choice_to_kind(choice: &str) -> Option<ContentKind> {
    match choice {
        "diagnostic" => Some(ContentKind::Diagnostic),
        "prose" => Some(ContentKind::Prose),
        "c_cpp" => Some(ContentKind::Code("cpp".to_string())),
        "rust" | "python" | "typescript" | "bash" | "json" | "go" | "sql" | "yaml" | "toml"
        | "css" | "html" => Some(ContentKind::Code(choice.to_string())),
        "other" => Some(ContentKind::Code(String::new())),
        _ => None,
    }
}

pub fn parse_liquid_response(body: &str) -> Option<LiquidClassification> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let answers = parsed.get("answers")?.as_object()?;
    // The secret verdict stands on its own: an unsure content kind must not discard it.
    let kind = answers
        .get("content_kind")
        .filter(|k| {
            k.get("confidence")
                .and_then(Value::as_f64)
                .is_some_and(|c| c >= 0.55)
        })
        .and_then(|k| k.get("choice"))
        .and_then(Value::as_str)
        .and_then(map_choice_to_kind);
    let contains_secret = answers
        .get("contains_secret")
        .and_then(|v| v.get("noul"))
        .and_then(Value::as_f64)
        .is_some_and(|p| p >= 0.75);
    Some(LiquidClassification {
        kind,
        contains_secret,
    })
}

pub fn build_request_body(text: &str) -> String {
    let clipped: String = text.chars().take(MAX_CHARS).collect();
    json!({
        "model": LIQUID_MODEL,
        "state": { "text": clipped },
        "questions": {
            "content_kind": {
                "type": "choice",
                "instructions": "What kind of content is `text`?",
                "criteria": {
                    "diagnostic": "Compiler error, stack trace, or failure log",
                    "rust": "Rust source code",
                    "python": "Python source code",
                    "typescript": "TypeScript or JavaScript source code",
                    "bash": "Shell commands or bash script",
                    "json": "JSON data",
                    "go": "Go source code",
                    "sql": "SQL query",
                    "yaml": "YAML config",
                    "toml": "TOML config",
                    "css": "CSS stylesheet",
                    "html": "HTML or JSX/TSX markup",
                    "c_cpp": "C or C++ source code",
                    "prose": "Natural language prose, documentation, or non-code text",
                    "other": "Code in another language"
                }
            },
            "contains_secret": {
                "type": "noul",
                "instructions": "Does `text` contain an API key, private token, password, or bearer credential?"
            }
        }
    })
    .to_string()
}

/// Quote a value for a curl config file (double-quoted string with backslash escapes).
fn curl_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// curl config (read from stdin with `-K -`) carrying the URL, key and body.
pub fn build_curl_config(api_key: &str, body: &str) -> String {
    let max_time = format!("{:.1}", BUDGET_MS as f64 / 1000.0 - 0.2);
    [
        format!("url = {}", curl_quote(LIQUID_DECISIONS_URL)),
        format!(
            "header = {}",
            curl_quote(&format!("Authorization: Bearer {api_key}"))
        ),
        format!("header = {}", curl_quote("Content-Type: application/json")),
        format!("data-binary = {}", curl_quote(body)),
        "silent".to_string(),
        "show-error".to_string(),
        "fail".to_string(),
        "proto = \"=https\"".to_string(),
        "connect-timeout = 1".to_string(),
        format!("max-time = {max_time}"),
    ]
    .join("\n")
        + "\n"
}

pub async fn classify_with_liquid(text: &str, api_key: &str) -> Option<LiquidClassification> {
    let key = api_key.trim();
    if key.is_empty() || text.trim().is_empty() {
        return None;
    }
    let config = build_curl_config(key, &build_request_body(text));
    let output = cmd("curl")
        .args(["-K", "-"])
        .stdin(config)
        .timeout_ms(BUDGET_MS)
        .run()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_liquid_response(std::str::from_utf8(&output.stdout).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_liquid_classification_and_secret_flag() {
        let body = r#"{
            "answers": {
                "content_kind": { "type": "choice", "choice": "rust", "confidence": 0.92 },
                "contains_secret": { "type": "noul", "noul": 0.88 }
            }
        }"#;
        assert_eq!(
            parse_liquid_response(body),
            Some(LiquidClassification {
                kind: Some(ContentKind::Code("rust".to_string())),
                contains_secret: true,
            })
        );
    }

    #[test]
    fn low_confidence_kind_is_dropped_but_secret_verdict_kept() {
        let body =
            r#"{"answers":{"content_kind":{"type":"choice","choice":"python","confidence":0.31}}}"#;
        assert_eq!(
            parse_liquid_response(body),
            Some(LiquidClassification {
                kind: None,
                contains_secret: false
            })
        );
        let body = r#"{"answers":{"content_kind":{"choice":"prose","confidence":0.4},"contains_secret":{"noul":0.95}}}"#;
        assert_eq!(
            parse_liquid_response(body),
            Some(LiquidClassification {
                kind: None,
                contains_secret: true
            })
        );
        assert_eq!(parse_liquid_response(r#"{"error":"x"}"#), None);
    }

    #[test]
    fn curl_config_escapes_quotes_backslashes_and_newlines() {
        assert_eq!(curl_quote(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(curl_quote("x\ny\u{7}"), r#""x\ny""#);
        // A key with a newline cannot inject an extra config line.
        let config = build_curl_config("k\nurl = \"http://evil\"", "{}");
        assert_eq!(config.matches("\nurl = ").count(), 0);
        assert!(config.starts_with("url = \"https://api.liquid.ai/"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn curl_accepts_generated_config_on_stdin() {
        if !crate::capture::on_path("curl") {
            return;
        }
        // The API host is pinned to localhost and proxies are disabled, so nothing leaves
        // the machine: a refused connection (7) proves curl parsed the config.
        let config = build_curl_config("secret-key", &build_request_body("fn \"main\"() {}\n"));
        let out = cmd("curl")
            .args([
                "-K",
                "-",
                "--noproxy",
                "*",
                "--resolve",
                "api.liquid.ai:443:127.0.0.1",
            ])
            .stdin(config)
            .run()
            .await
            .unwrap();
        let code = out.status.code().unwrap_or(-1);
        assert!(
            matches!(code, 7 | 28 | 35 | 60),
            "curl exit {code}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
