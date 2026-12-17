//! One way to run an external tool: bounded time, no orphans, no pipe deadlocks.
//!
//! Every child is spawned with `kill_on_drop`, so a timeout or an early return
//! never leaves it behind (a runaway `tesseract`). Scripts that start their own
//! helpers (the picker's `hyprpicker` freeze and `slurp`) run in their own
//! process group, and the whole group is killed unless the script succeeds.
//! Stdin is written while stdout/stderr are drained, so large images cannot
//! deadlock against a full output pipe.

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
    own_group: bool,
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

pub const SIGTERM: i32 = 15;
pub const SIGKILL: i32 = 9;

/// Send `sig` to a process (`pid > 0`) or a process group (`pid < 0`).
pub fn send_signal(pid: i32, sig: i32) {
    if pid != 0 && pid != -1 {
        // SAFETY: kill(2) has no memory effects; 0 and -1 (own group, everything) are refused above.
        unsafe {
            kill(pid, sig);
        }
    }
}

/// Kills a child's whole process group when dropped, unless disarmed.
struct GroupKill(Option<i32>);

impl Drop for GroupKill {
    fn drop(&mut self) {
        if let Some(pgid) = self.0 {
            send_signal(-pgid, SIGTERM);
            send_signal(-pgid, SIGKILL);
        }
    }
}

pub fn cmd(program: &'static str) -> Proc {
    Proc {
        program,
        args: Vec::new(),
        envs: Vec::new(),
        input: None,
        timeout: Duration::from_secs(10),
        daemonizes: false,
        own_group: false,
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

    /// For programs that fork a daemon inheriting stdio (wl-copy): wait for exit
    /// status, not pipe EOF; stderr is read only when the program fails.
    pub fn daemonizes(mut self) -> Self {
        self.daemonizes = true;
        self
    }

    /// Run in a new process group and kill the whole group on timeout, failure or drop.
    /// On success the group survives, so the caller owns what the script started.
    pub fn own_process_group(mut self) -> Self {
        self.own_group = true;
        self
    }

    /// Spawn a child for a long-running helper (the freeze overlay). Output is discarded.
    pub fn spawn_background(self) -> Result<Child, OcrError> {
        Command::new(self.program)
            .args(&self.args)
            .env_remove("LIQUID_API_KEY")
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
        let mut command = Command::new(program);
        if self.own_group {
            command.process_group(0);
        }
        let mut child = command
            .args(&self.args)
            .env_remove("LIQUID_API_KEY")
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
        // Declared after `child`, so it drops first: the group dies before kill_on_drop reaps.
        let mut group = GroupKill(
            self.own_group
                .then(|| child.id().and_then(|id| i32::try_from(id).ok()))
                .flatten(),
        );

        let stdin = child.stdin.take();
        let input = self.input;
        // A write error (EPIPE when the tool exits early) is not reported here:
        // the exit status and stderr describe the real failure.
        let writer = async move {
            if let (Some(mut pipe), Some(data)) = (stdin, input) {
                let _ = pipe.write_all(&data).await;
            }
        };

        let millis = self.timeout.as_millis() as u64;
        let wait_err = |e: std::io::Error| OcrError::Io {
            context: format!("Failed to wait for {program}"),
            detail: e.to_string(),
        };

        let work = async {
            if self.daemonizes {
                let stderr_task = child.stderr.take().map(|mut pipe| {
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut limited = (&mut pipe).take(64 * 1024);
                        let _ = limited.read_to_end(&mut buf).await;
                        buf
                    })
                });
                let ((), status) = tokio::join!(writer, child.wait());
                let status = status.map_err(wait_err)?;
                let mut stderr = Vec::new();
                if let Some(mut handle) = stderr_task {
                    if status.success() {
                        handle.abort();
                    } else if let Ok(Ok(buf)) =
                        tokio::time::timeout(Duration::from_millis(500), &mut handle).await
                    {
                        stderr = buf;
                    } else {
                        handle.abort();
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

        let result = match tokio::time::timeout(self.timeout, work).await {
            Ok(result) => result,
            Err(_) => Err(OcrError::Timeout {
                name: program,
                millis,
            }),
        };
        if result.as_ref().is_ok_and(|out| out.status.success()) {
            group.0 = None;
        }
        result
        // `group` then `child` drop here: on failure the group gets SIGTERM, and
        // kill_on_drop reaps the direct child if it is still running.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alive(pid: i32) -> bool {
        // kill(pid, 0) succeeds while the process exists (zombies included until reaped).
        unsafe { kill(pid, 0) == 0 }
    }

    fn read_pid(path: &std::path::Path) -> i32 {
        std::fs::read_to_string(path)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn timeout_kills_background_helpers_of_a_grouped_script() {
        // The picker script backgrounds a freeze, then blocks on slurp. A timeout
        // used to SIGKILL only the script and orphan the freeze.
        let dir = std::env::temp_dir().join(format!("proc-group-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("bg.pid");
        let script = format!("sleep 30 & echo $! > {}; sleep 30", pidfile.display());
        let err = cmd("sh")
            .args(["-c", &script])
            .own_process_group()
            .timeout_ms(400)
            .run()
            .await
            .unwrap_err();
        assert!(matches!(err, OcrError::Timeout { .. }));
        let bg = read_pid(&pidfile);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let survived = alive(bg)
            && !std::fs::read_to_string(format!("/proc/{bg}/stat"))
                .is_ok_and(|s| s.contains(") Z "));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!survived, "background helper outlived the timeout");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn successful_grouped_script_keeps_its_background_helper() {
        let dir = std::env::temp_dir().join(format!("proc-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("bg.pid");
        let script = format!("sleep 30 >/dev/null 2>&1 & echo $! > {}", pidfile.display());
        cmd("sh")
            .args(["-c", &script])
            .own_process_group()
            .daemonizes()
            .run()
            .await
            .unwrap();
        let bg = read_pid(&pidfile);
        let kept = alive(bg);
        send_signal(bg, SIGTERM);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(kept, "the freeze must survive until the caller ends it");
    }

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
