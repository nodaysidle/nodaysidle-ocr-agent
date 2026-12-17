//! `--paste`: paste the result into the window that was focused when the key was pressed.
//!
//! Works with any app, and was written for agent CLIs running in a terminal
//! (Monstar, Ghostty, ...). The text is pasted, never submitted: the terminal
//! delivers it as a bracketed paste and you press Enter yourself.
//!
//! On Omarchy it uses the system's universal paste (`o.universal_paste`), which
//! sends Ctrl+Shift+V to windows tagged `terminal` and Ctrl+V elsewhere, and
//! works around Hyprland's stuck synthetic-key bug. Elsewhere it falls back to
//! `wtype` with Ctrl+Shift+V (paste in terminals, plain-text paste in browsers).

use crate::error::{last_non_empty_line, OcrError};
use crate::proc::cmd;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub address: String,
    pub class: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteOutcome {
    Skipped,
    Pasted { into: String },
    Failed { reason: String },
}

pub fn parse_active_window(json: &str) -> Option<Window> {
    let v: Value = serde_json::from_str(json).ok()?;
    let address = v.get("address")?.as_str()?.to_string();
    if address.is_empty() {
        return None;
    }
    Some(Window {
        address,
        class: v
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// Friendly name for a window class: `dev.rockorager.monstar` -> `monstar`.
pub fn app_name(class: &str) -> String {
    let last = class.rsplit('.').next().unwrap_or(class);
    if last.is_empty() {
        "window".to_string()
    } else {
        last.to_ascii_lowercase()
    }
}

pub async fn active_window() -> Option<Window> {
    let out = cmd("hyprctl")
        .args(["-j", "activewindow"])
        .timeout_ms(2000)
        .run()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_active_window(&String::from_utf8_lossy(&out.stdout))
}

enum DispatchError {
    Unavailable,
    Failed(String),
}

fn is_unavailable_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    ["unknown", "not found", "invalid", "no such"]
        .iter()
        .any(|needle| lower.contains(needle))
}

async fn hyprctl_dispatch(expr: &str) -> Result<(), DispatchError> {
    let out = cmd("hyprctl")
        .args(["dispatch", expr])
        .timeout_ms(2000)
        .run()
        .await
        .map_err(|e| match e {
            OcrError::MissingTool(_) => DispatchError::Unavailable,
            other => DispatchError::Failed(other.notification_message()),
        })?;
    let reply = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && reply == "ok" {
        return Ok(());
    }
    let stderr = last_non_empty_line(&out.stderr);
    let detail = match (reply.is_empty(), stderr.is_empty()) {
        (false, false) => format!("{reply}: {stderr}"),
        (false, true) => reply,
        (true, false) => stderr,
        (true, true) => "hyprctl dispatch failed".to_string(),
    };
    if is_unavailable_message(&detail) {
        Err(DispatchError::Unavailable)
    } else {
        Err(DispatchError::Failed(detail))
    }
}

async fn wtype_paste() -> Result<(), String> {
    let out = cmd("wtype")
        .args([
            "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl",
        ])
        .timeout_ms(2000)
        .run()
        .await
        .map_err(|e| e.notification_message())?;
    out.success_or_tool("wtype")
        .map(|_| ())
        .map_err(|e| e.notification_message())
}

/// Paste the clipboard into `target` (the window focused at launch).
pub async fn paste_into(target: Option<&Window>) -> PasteOutcome {
    let Some(target) = target else {
        // On Hyprland a missing target means nothing was focused (or hyprctl failed)
        // at launch: a window that appears during selection is not where the user started.
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            return PasteOutcome::Failed {
                reason: "no window was focused when you started".to_string(),
            };
        }
        // Not on Hyprland: paste into whatever is focused.
        return match wtype_paste().await {
            Ok(()) => PasteOutcome::Pasted {
                into: "the focused window".to_string(),
            },
            Err(reason) => PasteOutcome::Failed { reason },
        };
    };

    // Never paste into a different window than the one the user started from.
    match active_window().await {
        Some(now) if now.address == target.address => {}
        Some(_) => {
            return PasteOutcome::Failed {
                reason: "focus moved to another window".to_string(),
            }
        }
        None => {
            return PasteOutcome::Failed {
                reason: "could not read the focused window".to_string(),
            }
        }
    }

    let into = app_name(&target.class);
    let result = match hyprctl_dispatch("o.universal_paste").await {
        Ok(()) => Ok(()),
        Err(DispatchError::Unavailable) => wtype_paste().await,
        Err(DispatchError::Failed(reason)) => Err(reason),
    };
    match result {
        Ok(()) => PasteOutcome::Pasted { into },
        Err(reason) => PasteOutcome::Failed { reason },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hyprctl_activewindow() {
        let json =
            r#"{"address":"0x5654c649e5b0","class":"dev.rockorager.monstar","title":"claude"}"#;
        assert_eq!(
            parse_active_window(json),
            Some(Window {
                address: "0x5654c649e5b0".into(),
                class: "dev.rockorager.monstar".into()
            })
        );
        // No focused window: hyprctl prints {} (or "Invalid").
        assert_eq!(parse_active_window("{}"), None);
        assert_eq!(parse_active_window("Invalid"), None);
    }

    #[test]
    fn friendly_app_names() {
        assert_eq!(app_name("dev.rockorager.monstar"), "monstar");
        assert_eq!(app_name("com.mitchellh.ghostty"), "ghostty");
        assert_eq!(app_name("firefox"), "firefox");
        assert_eq!(app_name(""), "window");
    }

    #[test]
    fn only_missing_helpers_allow_the_wtype_fallback() {
        assert!(is_unavailable_message("unknown request: o.universal_paste"));
        assert!(is_unavailable_message("Invalid dispatcher"));
        assert!(is_unavailable_message("o.universal_paste: not found"));
        assert!(!is_unavailable_message("timeout"));
        assert!(!is_unavailable_message("hyprctl dispatch failed"));
        assert!(!is_unavailable_message("ok"));
    }
}
