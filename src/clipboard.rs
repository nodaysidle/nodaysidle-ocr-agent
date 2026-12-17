use crate::error::OcrError;
use crate::proc::cmd;

/// Put `text` on the Wayland clipboard; `sensitive` keeps it out of history.
/// wl-copy forks a daemon that inherits stdio, so wait for exit status, not EOF.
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

/// Whether the clipboard still holds exactly `text` as plain text.
pub async fn matches(text: &str) -> bool {
    let output = cmd("wl-paste")
        .arg("--no-newline")
        .timeout_ms(1000)
        .run()
        .await;
    output.is_ok_and(|out| out.status.success() && out.stdout == text.as_bytes())
}
