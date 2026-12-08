//! One way to run an external tool: bounded time, no orphans, no pipe deadlocks.
//!
//! Every child is spawned with `kill_on_drop`, so a timeout or an early return
//! never leaves a process behind (a stuck `hyprpicker` freeze, a runaway
//! `tesseract`). Stdin is written while stdout/stderr are drained, so large
//! images cannot deadlock against a full output pipe.

use crate::error::{last_non_empty_line, OcrError};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    /// Turn a non-zero exit into `OcrError::Tool` carrying the last stderr line.
    pub fn success_or_tool(self, name: &'static str) -> Result<Output, OcrError> {
        if self.status.success() {
            Ok(self)
        } else {
            Err(OcrError::Tool {
                name,
                stderr: last_non_empty_line(&self.stderr),
            })
        }
    }
}

pub struct Proc {
    program: &'static str,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    input: Option<Vec<u8>>,
    timeout: Duration,
    daemonizes: bool,
}

pub fn cmd(program: &'static str) -> Proc {
    Proc {
        program,
        args: Vec::new(),
        envs: Vec::new(),
        input: None,
        timeout: Duration::from_secs(10),
        daemonizes: false,
    }
}

fn spawn_error(program: &'static str, e: &std::io::Error) -> OcrError {
    if e.kind() == std::io::ErrorKind::NotFound {
        OcrError::MissingTool(program)
    } else {
        OcrError::Io {
            context: format!("Failed to run {program}"),
            detail: e.to_string(),
        }
    }
}

impl Proc {
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.envs.push((key.to_string(), value.to_string()));
        self
    }

    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.input = Some(input.into());
        self
    }

    pub fn timeout_ms(mut self, ms: u64) -> Self {
        self.timeout = Duration::from_millis(ms);
        self
    }

    /// The program forks a long-lived child that inherits stdio (wl-copy keeps
    /// serving the clipboard). Waiting for EOF on its pipes would block until the
    /// clipboard changes, so wait for the exit status only and read stderr just
    /// when the program failed (then no daemon holds the pipe).
    pub fn daemonizes(mut self) -> Self {
        self.daemonizes = true;
        self
    }

    /// Spawn a child for a long-running helper (the freeze overlay). Output is discarded.
    pub fn spawn_background(self) -> Result<Child, OcrError> {
        Command::new(self.program)
            .args(&self.args)
            .envs(self.envs.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| spawn_error(self.program, &e))
    }

    pub async fn run(self) -> Result<Output, OcrError> {
        let program = self.program;
        let mut child = Command::new(program)
            .args(&self.args)
            .envs(self.envs.iter().map(|(k, v)| (k, v)))
            .stdin(if self.input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(if self.daemonizes {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| spawn_error(program, &e))?;

        let stdin = child.stdin.take();
        let input = self.input;
        // A write error (EPIPE when the tool exits early) is not reported here:
        // the exit status and stderr describe the real failure.
        let writer = async move {
            if let (Some(mut pipe), Some(data)) = (stdin, input) {
                let _ = pipe.write_all(&data).await;
            }
        };

        let seconds = self.timeout.as_secs().max(1);
        let wait_err = |e: std::io::Error| OcrError::Io {
            context: format!("Failed to wait for {program}"),
            detail: e.to_string(),
        };

        let work = async {
            if self.daemonizes {
                let stderr_pipe = child.stderr.take();
                let ((), status) = tokio::join!(writer, child.wait());
                let status = status.map_err(wait_err)?;
                let mut stderr = Vec::new();
                if !status.success() {
                    if let Some(mut pipe) = stderr_pipe {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(500),
                            pipe.read_to_end(&mut stderr),
                        )
                        .await;
                    }
                }
                Ok(Output {
                    status,
                    stdout: Vec::new(),
                    stderr,
                })
            } else {
                let mut out_pipe = child.stdout.take();
                let mut err_pipe = child.stderr.take();
                let mut stdout = Vec::new();
                let mut stderr = Vec::new();
                let read_out = async {
                    if let Some(p) = out_pipe.as_mut() {
                        let _ = p.read_to_end(&mut stdout).await;
                    }
                };
                let read_err = async {
                    if let Some(p) = err_pipe.as_mut() {
                        let _ = p.read_to_end(&mut stderr).await;
                    }
                };
                let ((), (), (), status) = tokio::join!(writer, read_out, read_err, child.wait());
                let status = status.map_err(wait_err)?;
                Ok(Output {
                    status,
                    stdout,
                    stderr,
                })
            }
        };

        match tokio::time::timeout(self.timeout, work).await {
            Ok(result) => result,
            Err(_) => Err(OcrError::Timeout {
                name: program,
                seconds,
            }),
        }
        // `child` drops here: kill_on_drop reaps anything still running after a timeout.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn daemonizing_tool_does_not_block_on_inherited_stderr() {
        // Regression for v0.2.0: wl-copy forks a daemon that inherits stderr, and
        // waiting for EOF stalled every capture for the full 10 s timeout.
        let started = std::time::Instant::now();
        let out = cmd("sh")
            .args(["-c", "sleep 5 & exit 0"])
            .daemonizes()
            .timeout_ms(3000)
            .run()
            .await
            .expect("sh should run");
        assert!(out.status.success());
        assert!(started.elapsed() < Duration::from_millis(1500));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stdin_is_streamed_and_output_collected() {
        let data = vec![b'x'; 512 * 1024]; // larger than a pipe buffer
        let out = cmd("wc").arg("-c").stdin(data).run().await.unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "524288");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn timeout_kills_and_reports() {
        let started = std::time::Instant::now();
        let err = cmd("sleep")
            .arg("5")
            .timeout_ms(200)
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, OcrError::Timeout { name: "sleep", .. }));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn missing_program_maps_to_missing_tool() {
        let err = cmd("nodaysidle-definitely-not-installed")
            .run()
            .await
            .unwrap_err();
        assert_eq!(
            err,
            OcrError::MissingTool("nodaysidle-definitely-not-installed")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn failure_carries_last_stderr_line() {
        let err = cmd("sh")
            .args(["-c", "echo noise >&2; echo 'the cause' >&2; exit 3"])
            .run()
            .await
            .unwrap()
            .success_or_tool("sh")
            .unwrap_err();
        assert_eq!(
            err,
            OcrError::Tool {
                name: "sh",
                stderr: "the cause".into()
            }
        );
    }
}
