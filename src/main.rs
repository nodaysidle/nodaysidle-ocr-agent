use clap::Parser;
use colored::Colorize;
use nodaysidle_ocr_agent::capture::{self, on_path};
use nodaysidle_ocr_agent::error::OcrError;
use nodaysidle_ocr_agent::formatter::{CodeFormatter, ContentKind};
use nodaysidle_ocr_agent::liquid::classify_with_liquid;
use nodaysidle_ocr_agent::notify::{self, Summary, LOW_CONFIDENCE};
use nodaysidle_ocr_agent::ocr::OcrEngine;
use nodaysidle_ocr_agent::paste::{self, PasteOutcome};
use nodaysidle_ocr_agent::{clipboard, image, qr, secrets};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Tesseract language(s), e.g. eng or eng+slv [default: $OMARCHY_OCR_LANGS, else eng]
    #[arg(short, long)]
    lang: Option<String>,

    /// Copy the recognised text without Markdown code fences
    #[arg(long)]
    raw: bool,

    /// Paste the result into the window that was focused when you started (never presses Enter)
    #[arg(short, long, visible_alias = "inject", short_alias = 'i')]
    paste: bool,

    /// Also print the result to stdout
    #[arg(short, long)]
    stdout: bool,

    /// Never send text to the Liquid classifier, even when LIQUID_API_KEY is set
    #[arg(long)]
    no_ai: bool,

    /// Read an image file instead of capturing the screen (`-` for stdin). With --stdout,
    /// only prints: no clipboard, no notification
    #[arg(long, value_name = "PATH")]
    image: Option<PathBuf>,
}

fn resolve_lang(flag: Option<String>, env: Option<String>) -> String {
    flag.or(env)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "eng".to_string())
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// One capture at a time: a double keypress must not stack two freezes and pickers.
/// `Ok(None)` when another capture holds the lock.
fn acquire_instance_lock(dir: &Path) -> Result<Option<std::fs::File>, OcrError> {
    let path = dir.join("way-ocr-agent.lock");
    let io_err = |e: std::io::Error| OcrError::Io {
        context: format!("Failed to lock {}", path.display()),
        detail: e.to_string(),
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(io_err)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(io_err(e)),
    }
}

fn read_image(path: &Path) -> Result<Vec<u8>, OcrError> {
    let io_err = |e: std::io::Error| OcrError::Io {
        context: format!("Failed to read {}", path.display()),
        detail: e.to_string(),
    };
    if path.as_os_str() == "-" {
        let mut buf = Vec::new();
        std::io::stdin().read_to_end(&mut buf).map_err(io_err)?;
        Ok(buf)
    } else {
        std::fs::read(path).map_err(io_err)
    }
}

/// Fail before the screen freezes, not after the user has dragged a box.
async fn preflight(cli: &Cli, lang: &str, scripted: bool) -> Result<(), OcrError> {
    let mut required: Vec<&'static str> = Vec::new();
    if cli.image.is_none() {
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

async fn run(cli: &Cli, scripted: bool) -> Result<(), OcrError> {
    let lang = resolve_lang(cli.lang.clone(), std::env::var("OMARCHY_OCR_LANGS").ok());
    preflight(cli, &lang, scripted).await?;

    let target = if cli.paste {
        paste::active_window().await
    } else {
        None
    };

    let image_bytes = match &cli.image {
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

    let debug = std::env::var_os("NODAYSIDLE_OCR_DEBUG").is_some();
    let started = std::time::Instant::now();
    let prepared = image::prepare(&image_bytes);
    let prepared_at = started.elapsed();
    let (ocr, qr_payload) = tokio::join!(
        OcrEngine::recognize(&prepared, &lang),
        qr::decode(&image_bytes)
    );
    if debug {
        eprintln!(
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
        );
    }

    // A QR code in the selection wins: it is what a QR-only selection is for.
    if let Some(payload) = qr_payload {
        // Whoever made the code chose these bytes: drop ESC and friends, so nothing can
        // end a bracketed paste early.
        let payload: String = payload
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        if cli.stdout {
            emit(&payload);
        }
        if scripted {
            return Ok(());
        }
        clipboard::copy(&payload, true).await?;
        let outcome = if cli.paste && payload.contains('\n') {
            PasteOutcome::Failed {
                reason: "the QR code holds several lines, check it first".to_string(),
            }
        } else {
            maybe_paste(cli, target.as_ref()).await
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
    let (mut text, mut kind) = if cli.raw {
        (layout.text.clone(), ContentKind::Prose)
    } else {
        CodeFormatter::format_layout(&layout, None)
    };
    if debug {
        eprintln!("debug: kind {}, secret {:?}", kind.label(), secret);
    }

    let liquid_key = std::env::var("LIQUID_API_KEY")
        .ok()
        .filter(|k| !k.is_empty() && !scripted && !cli.raw && !cli.no_ai && secret.is_none());

    // Clipboard first, so the classifier's network round trip never delays it.
    // While Liquid may still call it a secret, the copy is sensitive: clipboard
    // history records each copy as it happens, and a later copy cannot take it back.
    let mut copied = if scripted {
        Ok(())
    } else {
        clipboard::copy(&text, secret.is_some() || liquid_key.is_some()).await
    };

    if let Some(key) = liquid_key {
        let verdict = classify_with_liquid(&layout.text, &key).await;
        let mut reformatted = false;
        if let Some(verdict) = &verdict {
            if let Some(liquid_kind) = verdict.kind.clone().filter(|k| *k != kind) {
                (text, kind) = CodeFormatter::format_layout(&layout, Some(liquid_kind));
                reformatted = true;
            }
            if verdict.contains_secret {
                secret = Some("secret");
            }
        }
        if debug {
            eprintln!("debug: liquid {verdict:?}");
        }
        // Judged clean (or Liquid failed and the local verdict stands): copy once more,
        // non-sensitive, so it reaches history. A secret stays sensitive, re-copied
        // only if Liquid changed its formatting.
        if !scripted && copied.is_ok() && (secret.is_none() || reformatted) {
            copied = clipboard::copy(&text, secret.is_some()).await;
        }
    }

    if cli.stdout {
        emit(&text);
    }
    if scripted {
        return Ok(());
    }
    copied?;

    let outcome = maybe_paste(cli, target.as_ref()).await;
    notify::send(&notify::build(&Summary {
        kind: &kind,
        text: &text,
        words: layout.plain.split_whitespace().count(),
        secret,
        low_confidence: layout.mean_conf < LOW_CONFIDENCE,
        qr: false,
        paste: &outcome,
    }))
    .await;
    Ok(())
}

/// Print for a script; a reader that closed the pipe early (`| head -1`) is not an error.
fn emit(text: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout().lock(), "{text}");
}

async fn maybe_paste(cli: &Cli, target: Option<&paste::Window>) -> PasteOutcome {
    if cli.paste {
        paste::paste_into(target).await
    } else {
        PasteOutcome::Skipped
    }
}

/// Resolves with the shell exit code for the first SIGINT or SIGTERM.
async fn shutdown_signal() -> i32 {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut int), Ok(mut term)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = int.recv() => 130,
        _ = term.recv() => 143,
    }
}

async fn report(err: &OcrError, scripted: bool) {
    let msg = err.notification_message();
    eprintln!("{} {msg}", "error:".red().bold());
    if !scripted {
        notify::send(&notify::error(&msg)).await;
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let cli = Cli::parse();
    let scripted = cli.image.is_some() && cli.stdout;

    let _lock = if cli.image.is_none() {
        match acquire_instance_lock(&runtime_dir()) {
            Ok(Some(lock)) => Some(lock),
            // A second keypress while a capture is open: nothing to report.
            Ok(None) => {
                eprintln!("nodaysidle-ocr-agent is already running");
                return;
            }
            Err(err) => {
                report(&err, scripted).await;
                std::process::exit(err.exit_code());
            }
        }
    } else {
        None
    };

    // On SIGINT/SIGTERM drop the pipeline instead of dying in place, so the
    // freeze, the picker and every child are torn down by their destructors.
    let outcome = tokio::select! {
        result = run(&cli, scripted) => Ok(result),
        code = shutdown_signal() => Err(code),
    };
    // The select! has finished, so the pipeline future and its guards are dropped.
    match outcome {
        Err(code) => std::process::exit(code),
        Ok(Ok(())) | Ok(Err(OcrError::Cancelled)) => {}
        Ok(Err(err)) => {
            report(&err, scripted).await;
            std::process::exit(err.exit_code());
        }
    }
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
    fn single_instance_lock_blocks_second_acquire() {
        let dir = std::env::temp_dir().join(format!("way-ocr-lock-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = acquire_instance_lock(&dir).unwrap();
        let second = acquire_instance_lock(&dir).unwrap();
        drop(first);
        let third = acquire_instance_lock(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(second.is_none());
        assert!(third.is_some());
        assert!(acquire_instance_lock(Path::new("/nonexistent/dir")).is_err());
    }

    #[test]
    fn inject_flag_still_works_as_paste_alias() {
        assert!(Cli::try_parse_from(["x", "--inject"]).unwrap().paste);
        assert!(Cli::try_parse_from(["x", "-i"]).unwrap().paste);
        assert!(Cli::try_parse_from(["x", "-p"]).unwrap().paste);
    }
}
