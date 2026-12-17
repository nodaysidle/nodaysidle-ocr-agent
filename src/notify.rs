//! Desktop notifications: what was copied, a short preview, and anything to watch out for.
//!
//! Uses `omarchy-notification-send` (themed, Omarchy) and falls back to
//! `notify-send` when it is missing or fails. Secrets and QR payloads are never
//! shown, because notification history keeps them.

use crate::formatter::ContentKind;
use crate::paste::PasteOutcome;
use crate::proc::cmd;

const GLYPH_TEXT: &str = "󰴑";
const GLYPH_QR: &str = "󰐲";
const GLYPH_ERROR: &str = "󰅚";
const APP_NAME: &str = "nodaysidle-ocr-agent";

/// Below this mean tesseract confidence the notification asks for a check.
pub const LOW_CONFIDENCE: f32 = 70.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub glyph: &'static str,
    pub headline: String,
    pub body: String,
    pub critical: bool,
}

pub struct Summary<'a> {
    pub kind: &'a ContentKind,
    pub text: &'a str,
    pub words: usize,
    pub secret: Option<&'a str>,
    pub low_confidence: bool,
    pub qr: bool,
    pub paste: &'a PasteOutcome,
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// First `max_lines` non-empty lines, each cut to `max_chars`, without fence lines.
pub fn preview(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("```"))
        .collect();
    let mut out: Vec<String> = lines
        .iter()
        .take(max_lines)
        .map(|l| {
            let l = l.trim_end();
            if l.chars().count() > max_chars {
                let cut: String = l.chars().take(max_chars.saturating_sub(1)).collect();
                format!("{cut}…")
            } else {
                l.to_string()
            }
        })
        .collect();
    if lines.len() > max_lines {
        let rest = lines.len() - max_lines;
        out.push(format!(
            "… {rest} more line{}",
            if rest == 1 { "" } else { "s" }
        ));
    }
    out.join("\n")
}

pub fn build(s: &Summary) -> Notification {
    let mut body: Vec<String> = Vec::new();
    let (glyph, headline) = if s.qr {
        body.push("Contents hidden: QR codes often hold secrets".to_string());
        (GLYPH_QR, "QR code copied".to_string())
    } else {
        if let Some(name) = s.secret {
            body.push(format!(
                "Looks like a {name}: hidden here and kept out of clipboard history"
            ));
        } else {
            body.push(preview(s.text, 3, 90));
        }
        if s.low_confidence {
            body.push("Low OCR confidence: check it before sending".to_string());
        }
        (
            GLYPH_TEXT,
            format!("Copied {} · {}", s.kind.label(), plural(s.words, "word")),
        )
    };

    let mut critical = false;
    match s.paste {
        PasteOutcome::Skipped => {}
        PasteOutcome::Pasted { into } => body.push(format!("Pasted into {into}")),
        PasteOutcome::Failed { reason } => {
            critical = true;
            body.push(format!("Not pasted: {reason} (it is on the clipboard)"));
        }
    }

    Notification {
        glyph,
        headline,
        body: body.join("\n"),
        critical,
    }
}

pub fn error(message: &str) -> Notification {
    Notification {
        glyph: GLYPH_ERROR,
        headline: "OCR failed".to_string(),
        body: message.to_string(),
        critical: true,
    }
}

/// A body that is exactly one of the helper's flags (`-p`, `--exec`) would be
/// parsed as that flag; a zero-width space keeps it text.
fn safe_body(body: &str) -> String {
    if body.starts_with('-') {
        format!("\u{200B}{body}")
    } else {
        body.to_string()
    }
}

pub async fn send(n: &Notification) {
    let body = safe_body(&n.body);
    let mut args: Vec<String> = vec!["-g".into(), n.glyph.into()];
    if n.critical {
        args.extend(["-u".into(), "critical".into()]);
    }
    args.push(n.headline.clone());
    if !body.is_empty() {
        args.push(body.clone());
    }
    let sent = cmd("omarchy-notification-send")
        .args(args)
        .timeout_ms(3000)
        .run()
        .await
        .is_ok_and(|out| out.status.success());
    if sent {
        return;
    }

    let mut args: Vec<String> = vec!["-a".into(), APP_NAME.into()];
    if n.critical {
        args.extend(["-u".into(), "critical".into()]);
    }
    args.push("--".into());
    args.push(n.headline.clone());
    if !body.is_empty() {
        args.push(body);
    }
    let _ = cmd("notify-send").args(args).timeout_ms(3000).run().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary<'a>(kind: &'a ContentKind, text: &'a str, paste: &'a PasteOutcome) -> Summary<'a> {
        Summary {
            kind,
            text,
            words: 9,
            secret: None,
            low_confidence: false,
            qr: false,
            paste,
        }
    }

    #[test]
    fn success_shows_kind_count_and_preview_without_fences() {
        let kind = ContentKind::Code("rust".into());
        let n = build(&summary(
            &kind,
            "```rust\nfn main() {\n    run();\n}\n```",
            &PasteOutcome::Skipped,
        ));
        assert_eq!(n.headline, "Copied rust code · 9 words");
        assert_eq!(n.body, "fn main() {\n    run();\n}");
        assert!(!n.critical);
    }

    #[test]
    fn secrets_are_never_previewed() {
        let kind = ContentKind::Prose;
        let mut s = summary(&kind, "token ghp_abc", &PasteOutcome::Skipped);
        s.secret = Some("GitHub token");
        let n = build(&s);
        assert!(!n.body.contains("ghp_"));
        assert!(n.body.contains("GitHub token"));
    }

    #[test]
    fn qr_payload_is_hidden() {
        let kind = ContentKind::Prose;
        let mut s = summary(&kind, "otpauth://totp/x?secret=ABC", &PasteOutcome::Skipped);
        s.qr = true;
        let n = build(&s);
        assert_eq!(n.headline, "QR code copied");
        assert!(!n.body.contains("otpauth"));
    }

    #[test]
    fn paste_outcomes_are_reported_honestly() {
        let kind = ContentKind::Prose;
        let pasted = PasteOutcome::Pasted {
            into: "monstar".into(),
        };
        assert!(build(&summary(&kind, "hi", &pasted))
            .body
            .ends_with("Pasted into monstar"));
        let failed = PasteOutcome::Failed {
            reason: "focus moved to another window".into(),
        };
        let n = build(&summary(&kind, "hi", &failed));
        assert!(n.critical);
        assert!(n
            .body
            .ends_with("Not pasted: focus moved to another window (it is on the clipboard)"));
    }

    #[test]
    fn low_confidence_and_singular_words() {
        let kind = ContentKind::Prose;
        let mut s = summary(&kind, "hello", &PasteOutcome::Skipped);
        s.words = 1;
        s.low_confidence = true;
        let n = build(&s);
        assert_eq!(n.headline, "Copied text · 1 word");
        assert!(n.body.contains("Low OCR confidence"));
    }

    #[test]
    fn preview_truncates_lines_and_counts_the_rest() {
        let text = "a\nb\nc\nd\ne";
        assert_eq!(preview(text, 3, 90), "a\nb\nc\n… 2 more lines");
        let long = "x".repeat(100);
        assert_eq!(preview(&long, 3, 10).chars().count(), 10);
    }

    #[test]
    fn dash_bodies_stay_text() {
        assert_eq!(safe_body("-p"), "\u{200B}-p");
        assert_eq!(safe_body("ok"), "ok");
    }
}
