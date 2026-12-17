# HANDOFF — nodaysidle-ocr-agent

Updated 2026-12-17. Target: Arch Linux / Omarchy (Hyprland 0.57 with Lua config, Wayland).

## Goal

Take the screen-to-text agent to a production v0.3.0: select a region, then get clean text on the clipboard with indentation, code fences and secret handling, faster and more accurate than `omarchy-capture-text`, NormCap and similar tools. Optionally paste into the window you started from (Monstar, the user's terminal emulator). v0.3.0 is released on GitHub (the owner approved push and release).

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
- Tests: 72 (60 lib, 3 bin, 9 formatter). Independent review findings fixed (Liquid history leak, picker process group, secret verdict, paste with no target, mixed light/dark regions). clippy `-D warnings` and fmt are clean.
- Memory updated: Monstar is a terminal emulator, herdr is gone, corgi is out of scope.

## Left

1. **Owner check: done 2026-12-08.** The owner dragged SUPER+SHIFT+O over a Monstar terminal and pasted the result: "it works and its faster". Seen in that paste: a letter `O` was read as `0` (`SUPER+SHIFT+0`), a Tesseract glyph miss. There is no safe global fix, since real zeros must stay.
2. **Vault commit.** The vault note was saved on 2026-12-08 (operations `save-20261208-ocr-agent-v030` and `-checks`: OCR page, index, log, hot cache) but is not committed. The vault's rule is that lint must report 0 issues before a commit. The 4 remaining issues are stale Cascade V3 claim-ledger sources (`refresh_due` 2026-12-07), which are outside this project. Commit once they are resolved, or once the owner allows committing past them.

## Released

- Release `v0.3.0` (tag `e6b7695` → commit `8c89d3e`) is published as Latest.
- Asset `nodaysidle-ocr-agent-v0.3.0-x86_64-unknown-linux-gnu.tar.gz` (sha256 `c1de88d1…`) holds the binary, LICENSE and README.
- Source tarball sha256 `37ff7db3…`. Both PKGBUILDs are pinned and build with `makepkg` in a scratch dir; `check()` passes.
- The README `curl | tar` install was verified against the live release.
- `~/.local/bin/nodaysidle-ocr-agent` is the exact release binary. `way-ocr-agent` is a symlink to it.

## Since the first handoff

- Review fixes are in `5e77b38`.
- Large text is shrunk toward 14–24 px lines. Tall regions are read in parallel bands: a full window takes 0.85 s instead of 3.7 s.
- PNG `--image` input gets the same preprocessing.
- Vertical rules (pane borders, scrollbars) no longer merge every row into one text line (`8c89d3e`). This was found by a real-capture run.
- Installed: `~/.local/bin/nodaysidle-ocr-agent` 0.3.0. `way-ocr-agent` is now a symlink.

## Open questions

- `SMALL_TEXT_PX` (16) and `LARGE_TEXT_PX` (26) were calibrated on JetBrains Mono renders and two real Monstar windows. Proportional UI fonts are not benched.
- Tesseract drops lone `}` lines at 2x on some captures. That is a recognition miss, not a layout bug.

## Audit 2026-12-17

**Goal:** audit the code and propose improvements. The owner then approved applying the fixes.

**Done:** full source read. The problems below were reproduced, and all are fixed (the em dash in the follow-up below). `tests/audit_regressions.rs` covers the formatter and secret fixes; the QR, Liquid and closed-pipe fixes were checked by hand on the audit build and have no automated test. 75/75 tests, fmt and clippy `-D warnings` pass. Line numbers are from before the fixes:
- `qr.rs:12`: `zbarimg … -` writes the whole screenshot to a file in `/tmp` on each capture (tmpfs on this machine). `pnm:-` avoids it.
- `secrets.rs`: misses ordinary passwords, `scheme://user:pass@host`, non-JWT bearer tokens and curly-quoted values. With `LIQUID_API_KEY` set, missed text goes to Liquid.
- `main.rs:157`: QR control characters (`ESC[201~`) reach the output unchanged.
- `formatter.rs:313`: Rust with `match` is fenced as `typescript`; some prose is fenced as code.
- `formatter.rs:98`: a spaced em dash becomes `->` in comments and strings.
- `--stdout` panics (exit 101) when the reader closes the pipe.

**Installed:** the published `v0.3.0` release binary. Builds with these fixes were installed for part of 2026-12-17, then the owner had the release put back. `~/.local/bin/nodaysidle-ocr-agent` is now identical to `nodaysidle-ocr-agent.v0.3.0.bak` beside it (sha256 `d7d61bda…`), so the problems listed above are present in the installed tool. To install the fixed code: `cargo build --release --locked && install -m755 target/release/nodaysidle-ocr-agent ~/.local/bin/`.

**Follow-up (same day):** the em dash is fixed. Tesseract reads both `->` and a real em dash as `—`, so a dash now becomes an arrow only where a signature, closure, C++ member access or SQL `-> 'key'` calls for one; comments and strings keep it. A real `->` inside a comment therefore stays `—`. This also repairs a regression from the audit fixes (`9d3aa0b`): Python functions with a return type, or with parameters over several lines, were no longer fenced, and neither was TypeScript with `key: x => …` or an arrow after a return type. 77/77 tests. Old release code and new code were also compared on 12,225 snippets of real files with ` -> ` swapped for ` — `: two snippets that the old one labelled correctly now get another label (a Markdown note quoting Rust, a JSX fragment fenced as text).

**State:** committed locally, not pushed. GitHub `main` (`22da016`) still has the regression; the `v0.3.0` download does not.

**Left:** release the fixes. From reading only, not fixed: the clipboard race after Liquid (`main.rs:222`), a possible double paste (`paste.rs:137`), picker failures treated as cancel (`capture.rs:97`, `120`).

**Key files:** `src/qr.rs`, `src/secrets.rs`, `src/formatter.rs`, `src/main.rs`, `src/paste.rs`, `src/capture.rs`.

**Behaviour changes:** `--image X --stdout` no longer calls Liquid. QR decoding is skipped for TIFF and WebP files. A QR code with several lines is copied but not auto-pasted.

**Open questions:** version number for the next release.
