//! Region selection and in-memory capture.
//!
//! On Omarchy the selection uses `omarchy-capture-region smart --keep-freeze`,
//! the same picker as the system screenshot tool: drag a box, or click once to
//! take the whole window under the cursor. Elsewhere it falls back to
//! `hyprpicker` (freeze) + `slurp`. The freeze stays up until grim has the
//! pixels, so the capture matches what was selected, and it is torn down on
//! every path, including errors and cancellation.

use crate::error::{last_non_empty_line, OcrError};
use crate::proc::{cmd, send_signal, SIGKILL, SIGTERM};
use tokio::process::Child;

const PICKER: &str = "omarchy-capture-region";
const SELECTION_TIMEOUT_MS: u64 = 10 * 60 * 1000;

/// Ends the screen freeze when dropped.
enum Freeze {
    None,
    Child(Child),
    Pid(i32),
}

impl Drop for Freeze {
    fn drop(&mut self) {
        match self {
            Self::None => {}
            // kill_on_drop on the child handles it; start_kill makes it immediate.
            Self::Child(child) => {
                let _ = child.start_kill();
            }
            Self::Pid(pid) => {
                send_signal(*pid, SIGTERM);
                send_signal(*pid, SIGKILL);
            }
        }
    }
}

pub fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let candidate = dir.join(program);
            std::fs::metadata(&candidate)
                .map(|m| {
                    m.is_file()
                        && std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0
                })
                .unwrap_or(false)
        })
    })
}

/// Parse `omarchy-capture-region --keep-freeze` output: the freeze PID (possibly
/// empty) on the first line, the geometry on the last.
pub fn parse_picker_output(stdout: &str) -> (Option<i32>, Option<String>) {
    let lines: Vec<&str> = stdout.lines().collect();
    let pid = lines
        .first()
        .and_then(|l| l.trim().parse::<i32>().ok())
        .filter(|p| *p > 1);
    let geometry = lines
        .iter()
        .rev()
        .map(|l| l.trim())
        .find(|l| is_geometry(l))
        .map(str::to_string);
    (pid, geometry)
}

/// slurp's "X,Y WxH" format.
pub fn is_geometry(s: &str) -> bool {
    let Some((pos, size)) = s.split_once(' ') else {
        return false;
    };
    let Some((x, y)) = pos.split_once(',') else {
        return false;
    };
    let Some((w, h)) = size.split_once('x') else {
        return false;
    };
    x.parse::<i64>().is_ok()
        && y.parse::<i64>().is_ok()
        && w.parse::<u32>().is_ok_and(|w| w > 0)
        && h.parse::<u32>().is_ok_and(|h| h > 0)
}

fn is_quiet_cancel(code: Option<i32>, stderr: &[u8]) -> bool {
    code == Some(1) && stderr.iter().all(u8::is_ascii_whitespace)
}

/// slurp prints this to stderr and exits 1 when the user presses Escape.
const SLURP_CANCELLED: &str = "selection cancelled";

fn is_slurp_cancel(code: Option<i32>, stderr: &[u8]) -> bool {
    is_quiet_cancel(code, stderr)
        || (code == Some(1) && last_non_empty_line(stderr) == SLURP_CANCELLED)
}

async fn pick_with_omarchy() -> Result<(Freeze, String), OcrError> {
    let output = cmd(PICKER)
        .args(["smart", "--keep-freeze"])
        // The script backgrounds hyprpicker and slurp: on timeout or failure kill them all.
        .own_process_group()
        .timeout_ms(SELECTION_TIMEOUT_MS)
        .run()
        .await?;
    if !output.status.success() {
        if is_quiet_cancel(output.status.code(), &output.stderr) {
            return Err(OcrError::Cancelled);
        }
        return Err(OcrError::Tool {
            name: PICKER,
            stderr: last_non_empty_line(&output.stderr),
        });
    }
    let (pid, geometry) = parse_picker_output(&String::from_utf8_lossy(&output.stdout));
    let freeze = pid.map_or(Freeze::None, Freeze::Pid);
    match geometry {
        Some(g) => Ok((freeze, g)),
        None => Err(OcrError::EmptyGeometry),
    }
}

async fn pick_with_slurp() -> Result<(Freeze, String), OcrError> {
    let freeze = match cmd("hyprpicker").args(["-r", "-z"]).spawn_background() {
        Ok(child) => {
            // Give the overlay time to map before slurp grabs the pointer.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            Freeze::Child(child)
        }
        Err(_) => Freeze::None, // optional: capture without a freeze
    };
    let output = cmd("slurp").timeout_ms(SELECTION_TIMEOUT_MS).run().await?;
    if !output.status.success() {
        if is_slurp_cancel(output.status.code(), &output.stderr) {
            return Err(OcrError::Cancelled);
        }
        return Err(OcrError::Tool {
            name: "slurp",
            stderr: last_non_empty_line(&output.stderr),
        });
    }
    let geometry = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !is_geometry(&geometry) {
        return Err(OcrError::EmptyGeometry);
    }
    Ok((freeze, geometry))
}

/// Let the user pick a region and return it as a binary PPM, without touching disk.
pub async fn capture_region() -> Result<Vec<u8>, OcrError> {
    let (freeze, geometry) = if on_path(PICKER) {
        pick_with_omarchy().await?
    } else {
        pick_with_slurp().await?
    };
    // PPM skips grim's PNG encode (about 200 ms on a large region) and our decode.
    let shot = cmd("grim")
        .args(["-t", "ppm", "-g", &geometry, "-"])
        .timeout_ms(15_000)
        .run()
        .await;
    drop(freeze); // only after grim has the pixels
    Ok(shot?.success_or_tool("grim")?.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_output_with_and_without_freeze_pid() {
        assert_eq!(
            parse_picker_output("4242\n10,20 300x200\n"),
            (Some(4242), Some("10,20 300x200".to_string()))
        );
        assert_eq!(
            parse_picker_output("\n0,0 2560x1440\n"),
            (None, Some("0,0 2560x1440".to_string()))
        );
        assert_eq!(parse_picker_output("4242\n"), (Some(4242), None));
        assert_eq!(parse_picker_output(""), (None, None));
    }

    #[test]
    fn geometry_validation() {
        assert!(is_geometry("-1920,0 800x600"));
        assert!(!is_geometry("0,0 0x600"));
        assert!(!is_geometry("monitor:DP-1"));
        assert!(!is_geometry("selection cancelled"));
    }

    #[test]
    fn only_a_silent_exit_one_is_a_cancel() {
        assert!(is_quiet_cancel(Some(1), b""));
        assert!(is_quiet_cancel(Some(1), b" \n\t"));
        assert!(!is_quiet_cancel(Some(1), b"cannot connect"));
        assert!(!is_quiet_cancel(Some(2), b""));
        assert!(!is_quiet_cancel(None, b""));
    }

    #[test]
    fn slurp_escape_is_a_cancel_but_its_errors_are_not() {
        assert!(is_slurp_cancel(Some(1), b"selection cancelled\n"));
        assert!(is_slurp_cancel(Some(1), b""));
        assert!(!is_slurp_cancel(Some(1), b"cannot connect to Wayland\n"));
        assert!(!is_slurp_cancel(Some(2), b"selection cancelled\n"));
        assert!(!is_slurp_cancel(None, b"selection cancelled\n"));
    }

    #[test]
    fn finds_programs_on_path() {
        assert!(on_path("sh"));
        assert!(!on_path("nodaysidle-definitely-not-installed"));
    }
}
