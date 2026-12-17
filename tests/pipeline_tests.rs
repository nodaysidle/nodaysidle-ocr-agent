use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sandbox {
    dir: PathBuf,
    bin: PathBuf,
    runtime: PathBuf,
    clipboard: PathBuf,
    log: PathBuf,
    notify: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "nodaysidle-ocr-test-{}-{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        let runtime = dir.join("run");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&runtime).unwrap();
        let sandbox = Self {
            clipboard: dir.join("clipboard"),
            log: dir.join("log"),
            notify: dir.join("notify"),
            dir,
            bin,
            runtime,
        };
        sandbox.tool("grim", "#!/bin/sh\nexit 0\n");
        sandbox.tool("slurp", "#!/bin/sh\nexit 0\n");
        sandbox.tool("zbarimg", "#!/bin/sh\nexit 4\n");
        sandbox.tool(
            "tesseract",
            r#"#!/bin/sh
if [ "$1" = "--list-langs" ]; then
  printf 'List of available languages in "/usr/share/tessdata/" (2):\neng\n'
  exit 0
fi
cat > /dev/null
printf 'level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n'
printf '5\t1\t1\t1\t1\t1\t0\t0\t20\t10\t90.0\t%s\n' "${FAKE_WORD:-hello}"
"#,
        );
        sandbox.tool(
            "wl-copy",
            r#"#!/bin/sh
printf 'wl-copy %s\n' "$*" >> "$FAKE_LOG"
cat > "$FAKE_CLIPBOARD"
"#,
        );
        sandbox.tool(
            "wl-paste",
            r#"#!/bin/sh
if [ -f "$FAKE_CLIPBOARD" ]; then
  cat "$FAKE_CLIPBOARD"
else
  exit 1
fi
"#,
        );
        sandbox.tool(
            "omarchy-notification-send",
            "#!/bin/sh\nprintf 'notify %s\\n' \"$*\" >> \"$FAKE_NOTIFY\"\n",
        );
        sandbox.tool(
            "notify-send",
            "#!/bin/sh\nprintf 'notify %s\\n' \"$*\" >> \"$FAKE_NOTIFY\"\n",
        );
        sandbox.tool(
            "wtype",
            "#!/bin/sh\nprintf 'wtype %s\\n' \"$*\" >> \"$FAKE_LOG\"\ntouch \"$FAKE_DIR/wtype_done\"\n",
        );
        sandbox.tool(
            "hyprctl",
            r#"#!/bin/sh
if [ "$1" = "-j" ]; then
  printf '{"address":"0x1","class":"test.app"}\n'
  exit 0
fi
if [ "$1" = "dispatch" ]; then
  printf 'dispatch %s\n' "$2" >> "$FAKE_LOG"
  case "${FAKE_PASTE_MODE:-ok}" in
    ok)
      touch "$FAKE_DIR/paste_done"
      printf 'ok\n'
      ;;
    unavailable)
      printf 'unknown request: %s\n' "$2"
      ;;
    error)
      printf 'dispatch failed\n' >&2
      exit 1
      ;;
  esac
fi
exit 0
"#,
        );
        sandbox.tool(
            "curl",
            r#"#!/bin/sh
printf 'curl\n' >> "$FAKE_LOG"
cat > "$FAKE_DIR/liquid_stdin"
printf 'key=%s\n' "${LIQUID_API_KEY:-}" > "$FAKE_DIR/curl_env"
if [ -n "${FAKE_LIQUID_DELAY:-}" ]; then
  sleep "$FAKE_LIQUID_DELAY"
fi
if [ -n "${FAKE_LIQUID_DELAY:-}" ]; then
  if [ -f "$FAKE_DIR/paste_done" ]; then
    printf 'yes' > "$FAKE_DIR/paste_before_liquid_end"
  else
    printf 'no' > "$FAKE_DIR/paste_before_liquid_end"
  fi
fi
if [ "${FAKE_LIQUID_FOREIGN:-}" = "1" ]; then
  printf 'foreign' > "$FAKE_CLIPBOARD"
fi
printf '%s' '{"answers":{"content_kind":{"choice":"prose","confidence":0.9},"contains_secret":{"noul":0.1}}}'
"#,
        );
        sandbox
    }

    fn tool(&self, name: &str, script: &str) {
        let path = self.bin.join(name);
        fs::write(&path, script).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
    }

    fn image(&self) -> PathBuf {
        let path = self.dir.join("shot.ppm");
        let mut ppm = b"P6\n20 20\n255\n".to_vec();
        for y in 0..20 {
            for x in 0..20 {
                if x == 0 && y == 0 {
                    ppm.extend_from_slice(&[0, 0, 0]);
                } else {
                    ppm.extend_from_slice(&[255, 255, 255]);
                }
            }
        }
        fs::write(&path, ppm).unwrap();
        path
    }

    fn run(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut command = Command::new(env!("CARGO_BIN_EXE_nodaysidle-ocr-agent"));
        command
            .args(args)
            .env("PATH", path)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("FAKE_DIR", &self.dir)
            .env("FAKE_CLIPBOARD", &self.clipboard)
            .env("FAKE_LOG", &self.log)
            .env("FAKE_NOTIFY", &self.notify)
            .env_remove("LIQUID_API_KEY")
            .env_remove("NODAYSIDLE_OCR_DEBUG")
            .env_remove("OMARCHY_OCR_LANGS");
        for (key, value) in envs {
            command.env(key, value);
        }
        command.output().unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn notify(&self) -> String {
        fs::read_to_string(&self.notify).unwrap_or_default()
    }

    fn clipboard(&self) -> String {
        fs::read_to_string(&self.clipboard).unwrap_or_default()
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    fn image_str(&self) -> String {
        self.image().to_string_lossy().into_owned()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn scripted_image_stdout_prints_and_touches_nothing_else() {
    let sandbox = Sandbox::new("scripted");
    let image = sandbox.image_str();
    let out = sandbox.run(&["--image", &image, "--stdout"], &[]);
    assert!(out.status.success(), "{:?}", out);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello\n");
    assert!(out.stderr.is_empty());
    assert!(!Path::new(&sandbox.clipboard).exists());
    assert!(sandbox.notify().is_empty());
}

#[test]
fn picker_error_is_not_swallowed_as_a_cancel() {
    let sandbox = Sandbox::new("picker-error");
    sandbox.tool(
        "omarchy-capture-region",
        "#!/bin/sh\nprintf 'slurp: cannot connect to Wayland\\n' >&2\nexit 1\n",
    );
    let out = sandbox.run(&[], &[]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("omarchy-capture-region failed"), "{stderr}");
    assert!(stderr.contains("cannot connect to Wayland"), "{stderr}");
}

#[test]
fn picker_cancel_stays_quiet_and_exits_zero() {
    let sandbox = Sandbox::new("picker-cancel");
    sandbox.tool("omarchy-capture-region", "#!/bin/sh\nexit 1\n");
    let out = sandbox.run(&[], &[]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
    assert!(sandbox.notify().is_empty());
}

#[test]
fn liquid_copy_starts_sensitive_then_refreshes_and_strips_the_key_from_children() {
    let sandbox = Sandbox::new("liquid");
    let image = sandbox.image_str();
    let out = sandbox.run(
        &["--image", &image],
        &[("LIQUID_API_KEY", "test-key"), ("FAKE_WORD", "hello")],
    );
    assert!(out.status.success(), "{:?}", out);
    let log = sandbox.log();
    let copies: Vec<&str> = log.lines().filter(|l| l.starts_with("wl-copy")).collect();
    assert_eq!(copies.len(), 2, "{log}");
    assert!(copies[0].contains("--sensitive"), "{log}");
    assert!(!copies[1].contains("--sensitive"), "{log}");
    assert_eq!(sandbox.clipboard(), "hello");
    assert_eq!(sandbox.file("curl_env"), "key=\n");
    assert!(sandbox
        .file("liquid_stdin")
        .contains("Authorization: Bearer test-key"));
    assert!(sandbox.notify().contains("Copied text"));
}

#[test]
fn liquid_does_not_overwrite_a_clipboard_changed_in_flight() {
    let sandbox = Sandbox::new("liquid-foreign");
    let image = sandbox.image_str();
    let out = sandbox.run(
        &["--image", &image],
        &[("LIQUID_API_KEY", "test-key"), ("FAKE_LIQUID_FOREIGN", "1")],
    );
    assert!(out.status.success(), "{:?}", out);
    let log = sandbox.log();
    let copies = log.lines().filter(|l| l.starts_with("wl-copy")).count();
    assert_eq!(copies, 1, "{log}");
    assert_eq!(sandbox.clipboard(), "foreign");
}

#[test]
fn local_secret_skips_liquid_and_history() {
    let sandbox = Sandbox::new("secret");
    let image = sandbox.image_str();
    let out = sandbox.run(
        &["--image", &image],
        &[
            ("LIQUID_API_KEY", "test-key"),
            ("FAKE_WORD", "password:hunter2hunter2"),
        ],
    );
    assert!(out.status.success(), "{:?}", out);
    let log = sandbox.log();
    assert!(!log.contains("curl"), "{log}");
    assert_eq!(log.lines().filter(|l| l.starts_with("wl-copy")).count(), 1);
    assert!(log.contains("wl-copy --sensitive"), "{log}");
    assert!(!sandbox.notify().contains("hunter2"));
    assert!(sandbox.notify().contains("credential assignment"));
}

#[test]
fn paste_runs_before_liquid_finishes() {
    let sandbox = Sandbox::new("paste-concurrent");
    let image = sandbox.image_str();
    let out = sandbox.run(
        &["--image", &image, "--paste"],
        &[
            ("LIQUID_API_KEY", "test-key"),
            ("FAKE_LIQUID_DELAY", "1.0"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "test"),
        ],
    );
    assert!(out.status.success(), "{:?}", out);
    assert_eq!(sandbox.file("paste_before_liquid_end"), "yes");
    assert!(sandbox.log().contains("dispatch o.universal_paste"));
}

#[test]
fn paste_uses_wtype_only_when_universal_paste_is_unavailable() {
    let sandbox = Sandbox::new("paste-unavailable");
    let image = sandbox.image_str();
    let out = sandbox.run(
        &["--image", &image, "--paste"],
        &[
            ("FAKE_PASTE_MODE", "unavailable"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "test"),
        ],
    );
    assert!(out.status.success(), "{:?}", out);
    let log = sandbox.log();
    assert_eq!(
        log.lines().filter(|l| l.starts_with("wtype")).count(),
        1,
        "{log}"
    );
    assert!(log.contains("dispatch o.universal_paste"), "{log}");
}

#[test]
fn paste_does_not_fall_back_after_an_ambiguous_dispatch_failure() {
    let sandbox = Sandbox::new("paste-error");
    let image = sandbox.image_str();
    let out = sandbox.run(
        &["--image", &image, "--paste"],
        &[
            ("FAKE_PASTE_MODE", "error"),
            ("HYPRLAND_INSTANCE_SIGNATURE", "test"),
        ],
    );
    assert!(out.status.success(), "{:?}", out);
    assert!(!sandbox.log().contains("wtype"), "{}", sandbox.log());
    assert!(sandbox.notify().contains("Not pasted: dispatch failed"));
}
