use clap::Parser;
use colored::Colorize;
use nodaysidle_ocr_agent::error::OcrError;
use nodaysidle_ocr_agent::notify;
use nodaysidle_ocr_agent::pipeline::{self, Options};
use std::os::unix::fs::OpenOptionsExt;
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

fn runtime_dir_from(value: Option<std::ffi::OsString>) -> Result<PathBuf, OcrError> {
    value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && !path.as_os_str().is_empty())
        .ok_or_else(|| OcrError::Io {
            context: "XDG_RUNTIME_DIR is not set or not absolute".to_string(),
            detail: "required for the single-instance lock".to_string(),
        })
}

fn runtime_dir() -> Result<PathBuf, OcrError> {
    runtime_dir_from(std::env::var_os("XDG_RUNTIME_DIR"))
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
        .mode(0o600)
        .open(&path)
        .map_err(io_err)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(io_err(e)),
    }
}

/// Resolves with the shell exit code for the first SIGINT, SIGTERM or SIGHUP
/// (the terminal that started a capture closed).
async fn shutdown_signal() -> i32 {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut int), Ok(mut term), Ok(mut hup)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = int.recv() => 130,
        _ = term.recv() => 143,
        _ = hup.recv() => 129,
    }
}

async fn report(err: &OcrError, scripted: bool) {
    let msg = err.notification_message();
    pipeline::emit_stderr(&format!("{} {msg}", "error:".red().bold()));
    if !scripted {
        notify::send(&notify::error(&msg)).await;
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let cli = Cli::parse();
    let options = Options {
        lang: cli.lang,
        raw: cli.raw,
        paste: cli.paste,
        stdout: cli.stdout,
        no_ai: cli.no_ai,
        image: cli.image,
    };
    let scripted = options.scripted();

    let _lock = if options.image.is_none() {
        let runtime = match runtime_dir() {
            Ok(dir) => dir,
            Err(err) => {
                report(&err, scripted).await;
                std::process::exit(err.exit_code());
            }
        };
        match acquire_instance_lock(&runtime) {
            Ok(Some(lock)) => Some(lock),
            // A second keypress while a capture is open: nothing to report.
            Ok(None) => {
                pipeline::emit_stderr("nodaysidle-ocr-agent is already running");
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

    // On SIGINT/SIGTERM/SIGHUP drop the pipeline instead of dying in place, so the
    // freeze, the picker and every child are torn down by their destructors.
    let outcome = tokio::select! {
        result = pipeline::run(&options) => Ok(result),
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

    #[test]
    fn runtime_dir_must_be_absolute() {
        assert!(runtime_dir_from(Some("/run/user/1000".into())).is_ok());
        assert!(runtime_dir_from(Some("relative".into())).is_err());
        assert!(runtime_dir_from(Some("".into())).is_err());
        assert!(runtime_dir_from(None).is_err());
    }
}
