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
        let words = if prepared.bands.is_empty() {
            parse_tsv(&Self::tesseract_tsv(prepared.data.clone(), lang, prepared.normalized).await?)
        } else {
            // Tall regions: one tesseract per band, concurrently. Word boxes are moved
            // back to page coordinates and line keys made unique per band.
            let mut tasks = tokio::task::JoinSet::new();
            for (index, (top, data)) in prepared.bands.iter().cloned().enumerate() {
                let lang = lang.to_string();
                let normalized = prepared.normalized;
                tasks.spawn(async move {
                    let tsv = Self::tesseract_tsv(data, &lang, normalized).await;
                    (index, top, tsv)
                });
            }
            let mut results = Vec::with_capacity(prepared.bands.len());
            while let Some(joined) = tasks.join_next().await {
                let (index, top, tsv) = joined.map_err(|e| OcrError::Io {
                    context: "OCR task failed".to_string(),
                    detail: e.to_string(),
                })?;
                results.push((index, top, tsv?));
            }
            results.sort_by_key(|(index, ..)| *index);
            results
                .into_iter()
                .flat_map(|(index, top, tsv)| {
                    parse_tsv(&tsv).into_iter().map(move |mut word| {
                        word.top += top as i32;
                        word.line.0 += index as u32 * 100_000;
                        word
                    })
                })
                .collect()
        };

        let layout = reconstruct(&words);
        if layout.text.trim().is_empty() {
            return Err(OcrError::NoText);
        }
        Ok(layout)
    }

    async fn tesseract_tsv(
        image: Vec<u8>,
        lang: &str,
        normalized: bool,
    ) -> Result<String, OcrError> {
        let output = cmd("tesseract")
            .args(Self::tesseract_args(lang, normalized))
            // Tesseract's OpenMP threads cost more than they save, even on a full
            // window (bench: 3.6 s at 1 thread, 4.5 s at 4). Bands parallelise instead.
            .env("OMP_THREAD_LIMIT", "1")
            .stdin(image)
            .timeout_ms(20_000)
            .run()
            .await?
            .success_or_tool("tesseract")?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
