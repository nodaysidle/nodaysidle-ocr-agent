use crate::error::OcrError;
use crate::proc::cmd;

/// Put `text` on the Wayland clipboard. `sensitive` asks clipboard managers not
/// to keep it in history (secrets, QR payloads).
///
/// wl-copy forks a daemon that keeps serving the clipboard and inherits stdio,
/// so it runs in `daemonizes` mode: wait for the exit status, not for EOF.
pub async fn copy(text: &str, sensitive: bool) -> Result<(), OcrError> {
    let mut wl_copy = cmd("wl-copy");
    if sensitive {
        wl_copy = wl_copy.arg("--sensitive");
    }
    wl_copy
        .stdin(text.as_bytes().to_vec())
        .daemonizes()
        .timeout_ms(5000)
        .run()
        .await?
        .success_or_tool("wl-copy")
        .map(|_| ())
}
