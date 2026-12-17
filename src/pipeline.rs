use crate::capture::{self, on_path};
use crate::error::OcrError;
use crate::formatter::{CodeFormatter, ContentKind};
use crate::liquid::classify_with_liquid;
use crate::notify::{self, Summary, LOW_CONFIDENCE};
use crate::ocr::OcrEngine;
use crate::paste::{self, PasteOutcome};
use crate::{clipboard, image, qr, secrets};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Options {
    pub lang: Option<String>,
    pub raw: bool,
    pub paste: bool,
    pub stdout: bool,
    pub no_ai: bool,
    pub image: Option<PathBuf>,
}

impl Options {
    pub fn scripted(&self) -> bool {
        self.image.is_some() && self.stdout
    }
}

fn resolve_lang(flag: Option<String>, env: Option<String>) -> String {
    flag.or(env)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "eng".to_string())
}

/// Largest `--image` input read: a P6 at the pixel limit is 192 MB plus its header.
pub const MAX_INPUT_BYTES: u64 = 256 * 1024 * 1024;

fn too_big() -> OcrError {
    OcrError::BadImage(format!(
        "input is larger than {} MiB",
        MAX_INPUT_BYTES / (1024 * 1024)
    ))
}

fn read_image(path: &Path) -> Result<Vec<u8>, OcrError> {
    let io_err = |e: std::io::Error| OcrError::Io {
        context: format!("Failed to read {}", path.display()),
        detail: e.to_string(),
    };
    let mut buf = Vec::new();
    // One byte past the limit tells an oversized stream from one exactly at it.
    if path.as_os_str() == "-" {
        std::io::stdin()
            .lock()
            .take(MAX_INPUT_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(io_err)?;
    } else {
        let file = std::fs::File::open(path).map_err(io_err)?;
        if file.metadata().map_err(io_err)?.len() > MAX_INPUT_BYTES {
            return Err(too_big());
        }
        file.take(MAX_INPUT_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(io_err)?;
    }
    if buf.len() as u64 > MAX_INPUT_BYTES {
        return Err(too_big());
    }
    Ok(buf)
}

/// Fail before the screen freezes, not after the user has dragged a box.
async fn preflight(options: &Options, lang: &str, scripted: bool) -> Result<(), OcrError> {
    let mut required: Vec<&'static str> = Vec::new();
    if options.image.is_none() {
        // omarchy-capture-region runs slurp too, and fails quietly without it.
        required.extend(["grim", "slurp"]);
    }
    if !scripted {
        required.push("wl-copy");
    }
    if let Some(missing) = required.into_iter().find(|tool| !on_path(tool)) {
        return Err(OcrError::MissingTool(missing));
    }
    OcrEngine::check_langs(lang).await
}

/// Print for a script; a reader that closed the pipe early (`| head -1`) is not an error.
fn emit(text: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout().lock(), "{text}");
}

/// Print a diagnostic line. Unlike `eprintln!`, a closed stderr is not a panic.
pub fn emit_stderr(text: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr().lock(), "{text}");
}

fn sanitize_qr_payload(payload: &str) -> String {
    payload
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

async fn maybe_paste(options: &Options, target: Option<&paste::Window>) -> PasteOutcome {
    if options.paste {
        paste::paste_into(target).await
    } else {
        PasteOutcome::Skipped
    }
}

pub async fn run(options: &Options) -> Result<(), OcrError> {
    let scripted = options.scripted();
    let lang = resolve_lang(
        options.lang.clone(),
        std::env::var("OMARCHY_OCR_LANGS").ok(),
    );
    preflight(options, &lang, scripted).await?;

    let target = if options.paste {
        paste::active_window().await
    } else {
        None
    };

    let image_bytes = match &options.image {
        Some(path) => read_image(path)?,
        None => capture::capture_region().await?,
    };
    if image_bytes.is_empty() {
        return Err(OcrError::BadImage("empty input".to_string()));
    }
    if !image::looks_like_image(&image_bytes) {
        return Err(OcrError::BadImage(
            "not a PNG, JPEG, GIF, BMP, TIFF, WebP or PNM image".to_string(),
        ));
    }
    if let Some((width, height)) = image::oversized_dimensions(&image_bytes) {
        return Err(OcrError::BadImage(format!(
            "{width}x{height} is over the {} megapixel limit",
            image::MAX_IMAGE_PIXELS / 1_000_000
        )));
    }

    let debug = std::env::var_os("NODAYSIDLE_OCR_DEBUG").is_some();
    let started = std::time::Instant::now();
    let prepared = image::prepare(&image_bytes);
    let prepared_at = started.elapsed();
    let (ocr, qr_payload) = tokio::join!(
        OcrEngine::recognize(&prepared, &lang),
        qr::decode(&image_bytes)
    );
    if debug {
        emit_stderr(&format!(
            "debug: prepare {:?} (scale {:.1}x, line {:?} px, polarity {}), ocr+qr {:?}, conf {:.0}",
            prepared_at,
            prepared.scale,
            prepared.line_px,
            match (prepared.normalized, prepared.mixed, prepared.inverted) {
                (false, ..) => "untouched",
                (true, true, _) => "mixed",
                (true, false, true) => "inverted",
                (true, false, false) => "as-is",
            },
            started.elapsed() - prepared_at,
            ocr.as_ref().map_or(0.0, |l| l.mean_conf),
        ));
    }

    // A QR code in the selection wins: it is what a QR-only selection is for.
    if let Some(payload) = qr_payload
        .map(|payload| sanitize_qr_payload(&payload))
        .filter(|payload| !payload.is_empty())
    {
        if options.stdout {
            emit(&payload);
        }
        if scripted {
            return Ok(());
        }
        clipboard::copy(&payload, true).await?;
        let outcome = if options.paste && payload.contains('\n') {
            PasteOutcome::Failed {
                reason: "the QR code holds several lines, check it first".to_string(),
            }
        } else {
            maybe_paste(options, target.as_ref()).await
        };
        notify::send(&notify::build(&Summary {
            kind: &ContentKind::Prose,
            text: "",
            words: 0,
            secret: None,
            low_confidence: false,
            qr: true,
            paste: &outcome,
        }))
        .await;
        return Ok(());
    }

    let layout = ocr?;
    let mut secret = secrets::detect(&layout.text);
    let (mut text, mut kind) = if options.raw {
        (layout.text.clone(), ContentKind::Prose)
    } else {
        CodeFormatter::format_layout(&layout, None)
    };
    if debug {
        emit_stderr(&format!(
            "debug: kind {}, secret {:?}",
            kind.label(),
            secret
        ));
    }

    let liquid_key = std::env::var("LIQUID_API_KEY")
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| {
            !key.is_empty() && !scripted && !options.raw && !options.no_ai && secret.is_none()
        });

    let mut copied = if scripted {
        Ok(())
    } else {
        clipboard::copy(&text, secret.is_some() || liquid_key.is_some()).await
    };
    let clipboard_text = text.clone();

    // Paste runs alongside Liquid so the classifier never delays typing; Liquid
    // still updates the clipboard and notification before they are shown.
    let (liquid_verdict, paste_outcome) = if let Some(key) = liquid_key.as_deref() {
        let paste_now = async {
            if !scripted && copied.is_ok() {
                maybe_paste(options, target.as_ref()).await
            } else {
                PasteOutcome::Skipped
            }
        };
        let (verdict, outcome) = tokio::join!(classify_with_liquid(&layout.text, key), paste_now);
        (verdict, outcome)
    } else {
        let outcome = if !scripted && copied.is_ok() {
            maybe_paste(options, target.as_ref()).await
        } else {
            PasteOutcome::Skipped
        };
        (None, outcome)
    };

    let mut reformatted = false;
    if let Some(verdict) = &liquid_verdict {
        if let Some(liquid_kind) = verdict.kind.clone().filter(|k| *k != kind) {
            (text, kind) = CodeFormatter::format_layout(&layout, Some(liquid_kind));
            reformatted = true;
        }
        if verdict.contains_secret {
            secret = Some("secret");
        }
    }
    if debug {
        emit_stderr(&format!("debug: liquid {liquid_verdict:?}"));
    }
    // Only a Liquid run made a provisional (sensitive) copy: a clean verdict updates
    // it so the text reaches history. Without Liquid the first copy is already final.
    // Never overwrite a clipboard that changed while Liquid was in flight.
    if liquid_key.is_some() && !scripted && copied.is_ok() && (secret.is_none() || reformatted) {
        if clipboard::matches(&clipboard_text).await {
            copied = clipboard::copy(&text, secret.is_some()).await;
        } else if debug {
            emit_stderr("debug: clipboard changed during Liquid; not overwriting");
        }
    }

    if options.stdout {
        emit(&text);
    }
    if scripted {
        return Ok(());
    }
    copied?;

    notify::send(&notify::build(&Summary {
        kind: &kind,
        text: &text,
        words: layout.plain.split_whitespace().count(),
        secret,
        low_confidence: layout.mean_conf < LOW_CONFIDENCE,
        qr: false,
        paste: &paste_outcome,
    }))
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_flag_beats_env_beats_default() {
        assert_eq!(
            resolve_lang(Some("deu".into()), Some("eng+slv".into())),
            "deu"
        );
        assert_eq!(resolve_lang(None, Some(" eng+slv ".into())), "eng+slv");
        assert_eq!(resolve_lang(None, Some("  ".into())), "eng");
        assert_eq!(resolve_lang(None, None), "eng");
    }

    #[test]
    fn scripted_needs_image_and_stdout() {
        let mut options = Options {
            lang: None,
            raw: false,
            paste: false,
            stdout: true,
            no_ai: false,
            image: Some("-".into()),
        };
        assert!(options.scripted());
        options.stdout = false;
        assert!(!options.scripted());
        options.image = None;
        options.stdout = true;
        assert!(!options.scripted());
    }

    #[test]
    fn qr_payload_keeps_text_and_drops_terminal_controls() {
        assert_eq!(sanitize_qr_payload("a\u{1b}[201~b\nc\td"), "a[201~b\nc\td");
        assert_eq!(sanitize_qr_payload("\u{1b}\r\u{0}"), "");
    }
}
