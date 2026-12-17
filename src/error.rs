use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrError {
    Cancelled,
    MissingTool(&'static str),
    MissingLang { lang: String },
    NoText,
    EmptyGeometry,
    BadImage(String),
    Tool { name: &'static str, stderr: String },
    Timeout { name: &'static str, millis: u64 },
    Io { context: String, detail: String },
}

impl OcrError {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Cancelled => 0,
            Self::NoText => 2,
            _ => 1,
        }
    }

    pub fn notification_message(&self) -> String {
        match self {
            Self::Cancelled => "Selection cancelled".to_string(),
            Self::MissingTool(tool) => format!("Missing required tool: {tool}"),
            Self::MissingLang { lang } => {
                format!("Tesseract language '{lang}' not installed (install tesseract-data-{lang})")
            }
            Self::NoText => "No text found in the selected region".to_string(),
            Self::EmptyGeometry => "Empty selection geometry".to_string(),
            Self::BadImage(detail) => format!("Unreadable image: {detail}"),
            Self::Tool { name, stderr } => {
                if stderr.is_empty() {
                    format!("{name} failed")
                } else {
                    format!("{name} failed: {stderr}")
                }
            }
            Self::Timeout { name, millis } => {
                if millis % 1000 == 0 {
                    format!("{name} timed out after {}s", millis / 1000)
                } else {
                    format!("{name} timed out after {:.1}s", *millis as f64 / 1000.0)
                }
            }
            Self::Io { context, detail } => format!("{context}: {detail}"),
        }
    }
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.notification_message())
    }
}

impl std::error::Error for OcrError {}

/// Last non-empty line of a tool's stderr: the line that usually names the cause.
pub fn last_non_empty_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_exit_codes() {
        let cases = [
            (OcrError::Cancelled, 0, "Selection cancelled"),
            (OcrError::NoText, 2, "No text found in the selected region"),
            (
                OcrError::MissingTool("grim"),
                1,
                "Missing required tool: grim",
            ),
            (
                OcrError::MissingLang { lang: "slv".into() },
                1,
                "Tesseract language 'slv' not installed (install tesseract-data-slv)",
            ),
            (OcrError::EmptyGeometry, 1, "Empty selection geometry"),
            (
                OcrError::Tool {
                    name: "tesseract",
                    stderr: "Failed loading language 'slv'".into(),
                },
                1,
                "tesseract failed: Failed loading language 'slv'",
            ),
            (
                OcrError::Tool {
                    name: "grim",
                    stderr: String::new(),
                },
                1,
                "grim failed",
            ),
            (
                OcrError::Timeout {
                    name: "tesseract",
                    millis: 20_000,
                },
                1,
                "tesseract timed out after 20s",
            ),
            (
                OcrError::Timeout {
                    name: "curl",
                    millis: 2500,
                },
                1,
                "curl timed out after 2.5s",
            ),
            (
                OcrError::Io {
                    context: "Failed to run slurp".into(),
                    detail: "permission denied".into(),
                },
                1,
                "Failed to run slurp: permission denied",
            ),
        ];
        for (err, code, msg) in cases {
            assert_eq!(err.exit_code(), code, "{err:?}");
            assert_eq!(err.notification_message(), msg);
        }
    }

    #[test]
    fn last_line_skips_blank_trailers() {
        assert_eq!(
            last_non_empty_line(b"warn\nreal cause\n\n  \n"),
            "real cause"
        );
        assert_eq!(last_non_empty_line(b""), "");
    }
}
