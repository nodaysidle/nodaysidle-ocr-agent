# HANDOFF — nodaysidle-ocr-agent

Updated 2026-12-08. Target: Arch Linux / Omarchy (Hyprland 0.57 with Lua config, Wayland).

## Goal

Take the screen-to-text agent to a production v0.3.0: select a region, then get clean text on the clipboard with indentation, code fences and secret handling, faster and more accurate than `omarchy-capture-text`, NormCap and similar tools. Optionally paste into the window you started from (Monstar, the user's terminal emulator). Then release v0.3.0 on GitHub (the owner approved push and release).

## Done

- **Pipeline rewrite** (commit `a7c8d3f`):
  - Selection with `omarchy-capture-region smart --keep-freeze`, falling back to hyprpicker + slurp.
  - `grim -t ppm` captures into RAM (no temp files, as AGENTS.md requires).
  - Images are normalised in Rust: grayscale, inverted when dark, upscaled 2x when lines are under 16 px.
  - Tesseract outputs TSV and runs single-threaded, then the layout is rebuilt from word boxes.
  - Pieces that run alongside: formatter, local secret scan, zbar QR decoding, `wl-copy` (with `--sensitive` for secrets and QR), optional Liquid, optional paste, notification.
- **10-second clipboard stall fixed.** `src/proc.rs` waits for the daemonizing `wl-copy` by exit status, not EOF.
- **Bench** (`bench/ocr_bench.py --agent BIN`, 19 px, 4 samples × 2 themes):

  | | Time | CER | Indentation correct |
  |---|---|---|---|
  | v0.2 | 1045 ms | 0.046 | 38 % |
  | Now | 506 ms | 0.034 | 100 % |

  At 12/14/16 px the result holds: 0.038/0.035/0.032 CER and 100 % indentation.
- **herdr/tmux injection removed.** `--paste` replaces it, with `--inject`/`-i` kept as aliases. It uses Omarchy `o.universal_paste` and falls back to wtype. It refuses when focus moved, and never presses Enter.
- **Liquid stays on whenever `LIQUID_API_KEY` is set** (owner's choice):
  - The key and the text go to `curl -K -` on stdin, never on argv.
  - The clipboard is filled before the network call.
  - Liquid is skipped when a local secret is found.
  - The time budget is 2.5 s.
- Tests: 67 (55 lib, 3 bin, 9 formatter). Independent review findings fixed (Liquid history leak, picker process group, secret verdict, paste with no target, mixed light/dark regions). clippy `-D warnings` and fmt are clean.
- Memory updated: Monstar is a terminal emulator, herdr is gone, corgi is out of scope.

## Left

1. Release: push `main`, then build the tarball from a clean `git archive` of the tag. It holds `nodaysidle-ocr-agent`, `LICENSE` and `README.md` at the top level. Tag `v0.3.0`, run `gh release create` with the tarball and its `.sha256`, then pin both PKGBUILD checksums and push.
2. Verify the release: run the README `curl | tar` install into a scratch dir, and `makepkg` both PKGBUILDs without installing.
3. Vault note: update `wiki/concepts/Nodaysidle-OCR-Agent.md` via the claude-obsidian save skill. The vault already has 4 lint issues that are not from this work; leave them alone and report them.
4. Owner check: no human drag through SUPER+SHIFT+O has been done yet. Every automated run used `--image`, fake pickers, or a real picker with a fixed geometry.

## Key files

- `src/main.rs`: CLI and orchestration.
- `src/proc.rs`: the child-process runner.
- `src/image.rs`: preprocessing.
- `src/layout.rs`: rebuilds layout from TSV.
- `src/formatter.rs`: detects the kind, fixes glyphs and adds fences.
- `src/secrets.rs`, `src/qr.rs`, `src/paste.rs`, `src/notify.rs`, `src/clipboard.rs`, `src/liquid.rs`, `src/capture.rs`, `src/ocr.rs`.
- `bench/ocr_bench.py`: the accuracy and speed bench.
- `tests/fixtures/`: TSV and ground truth.

## Since the first handoff

- Review fixes are in `5e77b38`.
- Large text is shrunk toward 14–24 px lines. Tall regions are read in parallel bands: a full window takes 0.85 s instead of 3.7 s.
- PNG `--image` input gets the same preprocessing.
- Installed: `~/.local/bin/nodaysidle-ocr-agent` 0.3.0. `way-ocr-agent` is now a symlink.

## Open questions

- `SMALL_TEXT_PX` (16) and `LARGE_TEXT_PX` (26) were calibrated on JetBrains Mono renders and two real Monstar windows. Proportional UI fonts are not benched.
- Tesseract drops lone `}` lines at 2x on some captures. That is a recognition miss, not a layout bug.
