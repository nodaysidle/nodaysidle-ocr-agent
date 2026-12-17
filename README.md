# nodaysidle-ocr-agent

Select any region of the screen and get its text on the clipboard. Code keeps its indentation and arrives fenced, compiler errors arrive as diagnostics, and secrets stay out of clipboard history. It is built for Wayland and Hyprland (Omarchy) and for pasting into AI coding agents.

Press the key, drag a box over a video, a VM console, a screenshot in a chat, or a tooltip you can't select, and paste:

````text
```python
def parse_config(path: str) -> dict:
    """Load the config file and merge defaults."""
    with open(path, encoding="utf-8") as handle:
        data = json.load(handle)
```
````

## Why this one

| | nodaysidle-ocr-agent | `omarchy-capture-text` |
|---|---|---|
| OCR time after you release the mouse | **511 ms** | 837 ms |
| Character error rate | **3.4 %** | 4.2 % |
| Code lines with correct indentation | **100 %** | 38 % |
| Code fences + language (Rust, Python, TS, Go, C/C++, shell, SQL, JSON, YAML, TOML) | yes | no |
| Compiler/traceback detection, `-->` pointers repaired | yes | no |
| OCR glyph fixes in code (`—` → `->`/`--`, curly quotes, lone `}`) | yes | no |
| Secrets (API keys, tokens, private keys, JWTs) kept out of clipboard history and previews | yes | no |
| QR codes decoded | yes | no |
| Paste back into the window you started from | `--paste` | no |
| Click a window instead of dragging | yes | no |
| Errors reported in a notification | yes | silent exit |

Large regions gain the most. A full 1270×1398 terminal window takes 0.85 s, against 3.7 s read as one image. Large and zoomed text, such as video, slides and presentations, keeps 100 % indentation and 3.4–3.9 % CER from 24 to 96 px, while `omarchy-capture-text` gets 31–38 % indentation and 4.2–5.9 % CER, and takes 1.8–2.4x as long.

These numbers come from `bench/ocr_bench.py`. It renders code (Python, Rust), prose and a rustc diagnostic in JetBrains Mono 19 px in a dark and a light theme, then OCRs each one three times. Our number is the whole process: spawn, preprocessing, OCR and formatting. The `omarchy-capture-text` number is the tesseract call alone. Results hold at 12, 14 and 16 px too: 3.2–3.8 % CER and 100 % indentation.

Where the speed and accuracy come from:

- **Pixels stay in RAM** as raw PPM from `grim`. Nothing is written to disk.
- **Preparation covers captured PPM and PNG/PNM `--image` input**; JPEG, GIF, BMP, TIFF and WebP are passed to tesseract as-is, without grayscale, inversion, scaling or banding.
- **The image is prepared in Rust before tesseract sees it:**
  - It is converted to grayscale, and dark themes are inverted to dark-on-light, which lets tesseract skip its second, inverted pass.
  - It is upscaled 2x only when text lines are under 16 px, and shrunk when they are 26 px or more. Tesseract reads best at about 14–24 px, and it drops lone `}` lines from very large text.
  - Tesseract runs single-threaded, because its OpenMP threads cost more than they save. A tall region is cut into bands at blank rows instead, and the bands are read in parallel, up to 6 at once.
- **Light and dark regions are handled separately.** A dark code block on a light page, or a light dialog over a dark editor, is normalised region by region, so both parts are read.
- **The layout is rebuilt** from tesseract's word boxes: indentation, column alignment and blank lines, measured in character widths.

## Install (Arch / Omarchy)

```bash
sudo pacman -S --needed grim slurp tesseract tesseract-data-eng wl-clipboard
# optional: zbar (QR codes), wtype (paste fallback), hyprpicker (freeze outside Omarchy), curl (Liquid)
```

Precompiled binary:

```bash
curl -fsSL https://github.com/nodaysidle/nodaysidle-ocr-agent/releases/download/v0.3.0/nodaysidle-ocr-agent-v0.3.0-x86_64-unknown-linux-gnu.tar.gz \
  | tar -xz -C ~/.local/bin/ nodaysidle-ocr-agent
ln -sf nodaysidle-ocr-agent ~/.local/bin/way-ocr-agent
```

From source:

```bash
git clone https://github.com/nodaysidle/nodaysidle-ocr-agent.git && cd nodaysidle-ocr-agent
cargo build --release --locked
install -Dm755 target/release/nodaysidle-ocr-agent ~/.local/bin/nodaysidle-ocr-agent
ln -sf nodaysidle-ocr-agent ~/.local/bin/way-ocr-agent
```

`packaging/` has `PKGBUILD` (from source) and `PKGBUILD.bin` (release binary).

## Bind a key (Hyprland Lua config)

`SUPER + SHIFT + O` opens Obsidian on Omarchy, so unbind it first, or pick another key:

```lua
hl.unbind("SUPER + SHIFT + O")
o.bind("SUPER + SHIFT + O", "OCR to clipboard", "~/.local/bin/nodaysidle-ocr-agent")
-- or paste straight into the terminal/agent you were in:
o.bind("SUPER + SHIFT + ALT + O", "OCR and paste", "~/.local/bin/nodaysidle-ocr-agent --paste")
```

## Use

```text
Usage: nodaysidle-ocr-agent [OPTIONS]

Options:
  -l, --lang <LANG>   Tesseract language(s), e.g. eng or eng+slv [default: $OMARCHY_OCR_LANGS, else eng]
      --raw           Copy the recognised text without Markdown code fences
  -p, --paste         Paste the result into the window that was focused when you started (never presses Enter) [alias: --inject]
  -s, --stdout        Also print the result to stdout
      --no-ai         Never send text to the Liquid classifier, even when LIQUID_API_KEY is set
      --image <PATH>  Read an image file instead of capturing the screen (`-` for stdin). With --stdout, only prints: no clipboard, no notification
```

- **Selecting.** With Omarchy, the screen freezes, and you can drag a box or click a window to take all of it. Elsewhere it uses `hyprpicker` and `slurp`. Esc cancels quietly.
- **Notification.** It shows what was copied ("Copied rust code · 42 words"), a three-line preview, and a warning when OCR confidence is low. Failures always notify, with the real reason, for example "install tesseract-data-deu".
- **`--paste`.** It remembers the window focused at launch, and pastes there with Omarchy's universal paste (Ctrl+Shift+V in terminals, Ctrl+V elsewhere), or with `wtype` as a fallback. It never presses Enter. If focus moved to another window, or no window was focused when you started, it refuses, and the text stays on the clipboard.
- **Scripting.** `nodaysidle-ocr-agent --image shot.png --stdout` (or `--image -` on stdin) prints the result and touches nothing else.
- **One at a time.** A second press while a capture is open is ignored.
- **Exit codes.** 0 on success or cancel, 2 when no text was found, 1 on any other error.

## Privacy and secrets

- **OCR is local.** Tesseract runs on your machine, and the pixels never leave RAM.
- **Secret detection.** Text that looks like a secret is copied with `wl-copy --sensitive`, so clipboard managers skip their history, and the notification names the kind without showing it. Detected kinds:
  - private key blocks
  - `sk-…`, `ghp_…`, `github_pat_…`, `glpat-…`, `xox?-…`, `AKIA…`, `AIza…`, `sk_live_…`, `npm_…`, `hf_…`, `pypi-…`
  - JWTs
  - `password=`/`token:`-style assignments
- **QR codes.** Their payloads are treated the same way, since they often hold TOTP seeds or Wi-Fi passwords.
- **Optional Liquid classifier.** When `LIQUID_API_KEY` is set, up to 6000 characters of the recognised text are sent to Liquid's d1.2 API (`api.liquid.ai`, HTTPS only) for a second opinion on the language and on secrets.
  - The clipboard is filled first, so the call never delays it. With `--paste`, pasting starts immediately after the local copy; Liquid still updates the clipboard and notification when its verdict arrives.
  - The call has a 2.5 s budget, and on any failure the local result stands.
  - The copy is refreshed only if the clipboard still holds the text this capture put there.
  - It is skipped automatically when a local secret is found.
  - The key and text go to `curl` on stdin, so they never appear in the process list.
  - `--no-ai` or `--raw` turns it off for a capture. Unset the key to turn it off for good.

## Develop

```bash
cargo test                      # unit tests + TSV layout fixtures (no screen needed)
cargo clippy --all-targets -- -D warnings
python3 bench/ocr_bench.py --agent target/release/nodaysidle-ocr-agent   # needs python-pillow, tesseract
```

Set `NODAYSIDLE_OCR_DEBUG=1` to print the preprocessing and OCR timings to stderr.

## License

MIT. Copyright (c) 2026 nodaysidle.
