use crate::error::OcrError;
use crate::image::Prepared;
use crate::layout::{parse_tsv, reconstruct, Layout};
use crate::proc::cmd;

pub struct OcrEngine;

impl OcrEngine {
    /// Verify all requested `+`-separated languages are present in `tesseract --list-langs` output.
    pub fn validate_langs(requested: &str, list_langs_stdout: &str) -> Result<(), OcrError> {
        let available: Vec<&str> = list_langs_stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("List of available languages"))
            .collect();

        for part in requested
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !available.contains(&part) {
                return Err(OcrError::MissingLang {
                    lang: part.to_string(),
                });
            }
        }
        Ok(())
    }

    /// Check installed tesseract languages (about 20 ms) before the screen is frozen.
    pub async fn check_langs(requested: &str) -> Result<(), OcrError> {
        let output = cmd("tesseract")
            .arg("--list-langs")
            .timeout_ms(5000)
            .run()
            .await?
            .success_or_tool("tesseract")?;
        Self::validate_langs(requested, &String::from_utf8_lossy(&output.stdout))
    }

    pub fn tesseract_args(lang: &str, normalized: bool) -> Vec<String> {
        let mut args: Vec<String> = [
            "stdin",
            "stdout",
            "--oem",
            "1",
            "--psm",
            "6",
            "-l",
            lang,
            "--dpi",
            "300",
            "-c",
            "preserve_interword_spaces=1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        if normalized {
            // The image is already dark-on-light: skip tesseract's inverted retry per line.
            args.extend(["-c".to_string(), "tessedit_do_invert=0".to_string()]);
        }
        args.push("tsv".to_string());
        args
    }

    /// Run tesseract on a prepared image and rebuild the text layout from its word boxes.
    pub async fn recognize(prepared: &Prepared, lang: &str) -> Result<Layout, OcrError> {
        if !prepared.has_ink {
            return Err(OcrError::NoText);
        }
        let output = cmd("tesseract")
            .args(Self::tesseract_args(lang, prepared.normalized))
            // Tesseract's OpenMP threads cost more than they save on screen-sized regions
            // (bench/ocr_bench.py: about 25% faster single-threaded).
            .env("OMP_THREAD_LIMIT", "1")
            .stdin(prepared.data.clone())
            .timeout_ms(20_000)
            .run()
            .await?
            .success_or_tool("tesseract")?;

        let layout = reconstruct(&parse_tsv(&String::from_utf8_lossy(&output.stdout)));
        if layout.text.trim().is_empty() {
            return Err(OcrError::NoText);
        }
        Ok(layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_langs_missing_gives_install_hint() {
        let sample = "List of available languages in \"/usr/share/tessdata/\" (2):\neng\nosd\n";
        assert_eq!(OcrEngine::validate_langs("eng", sample), Ok(()));
        let err = OcrEngine::validate_langs("eng+slv", sample).unwrap_err();
        assert_eq!(
            err.notification_message(),
            "Tesseract language 'slv' not installed (install tesseract-data-slv)"
        );
    }

    #[test]
    fn invert_retry_is_skipped_only_for_normalized_images() {
        let normalized = OcrEngine::tesseract_args("eng", true);
        assert!(normalized.contains(&"tessedit_do_invert=0".to_string()));
        assert_eq!(normalized.last().map(String::as_str), Some("tsv"));
        let raw = OcrEngine::tesseract_args("eng", false);
        assert!(!raw.iter().any(|a| a.contains("do_invert")));
    }
}
