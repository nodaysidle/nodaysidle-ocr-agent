#!/usr/bin/env python3
"""OCR accuracy/latency bench for nodaysidle-ocr-agent.

Renders known text the way a terminal shows it (JetBrains Mono 14pt at
scale 1, dark and light themes), feeds it to tesseract under several
configurations and reports wall time, character error rate (CER) on
whitespace-normalised text, and indentation accuracy.

Everything stays in memory: images are piped to tesseract on stdin.

    python3 -I bench/ocr_bench.py                 # tesseract configs
    python3 -I bench/ocr_bench.py --agent BIN     # also run BIN --image - --stdout

Requires: python-pillow, tesseract, tesseract-data-eng.
"""

import argparse
import io
import os
import statistics
import subprocess
import sys
import time

from PIL import Image, ImageDraw, ImageFont, ImageOps

FONT = "/usr/share/fonts/TTF/JetBrainsMonoNerdFont-Regular.ttf"
FONT_PX = 19  # 14pt at 96 dpi, as Monstar/Ghostty render at scale 1
THEMES = {
    "dark": ("#11111B", "#D6DAE8"),
    "light": ("#FAF4ED", "#575279"),
}

SAMPLES = {
    "python": '''def parse_config(path: str) -> dict:
    """Load the config file and merge defaults."""
    with open(path, encoding="utf-8") as handle:
        data = json.load(handle)
    result = {}
    for key, value in data.items():
        if isinstance(value, dict):
            result[key] = {**DEFAULTS.get(key, {}), **value}
        elif value is None:
            continue
        else:
            result[key] = value
    return result''',
    "rust": '''pub fn checksum(bytes: &[u8]) -> u32 {
    let mut total: u32 = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if index % 2 == 0 {
            total = total.wrapping_add(u32::from(*byte));
        } else {
            total ^= u32::from(*byte) << 8;
        }
    }
    println!("checksum = {total:#x}");
    total
}''',
    "prose": '''The capture pipeline keeps every frame in memory. When the user
selects a region, the compositor hands the pixels to the recogniser,
which returns plain text in a fraction of a second. Nothing is written
to disk, and the result lands on the clipboard ready to paste into an
agent prompt, an issue tracker or a chat window.''',
    "diagnostic": '''error[E0308]: mismatched types
  --> src/main.rs:14:21
   |
14 |     let count: u32 = items.len();
   |                ---   ^^^^^^^^^^^ expected `u32`, found `usize`
   |                |
   |                expected due to this''',
}


def render(text, theme):
    bg, fg = THEMES[theme]
    font = ImageFont.truetype(FONT, FONT_PX)
    lines = text.split("\n")
    char_w = font.getlength("M")
    line_h = int(FONT_PX * 1.35)
    width = int(char_w * max(len(l) for l in lines)) + 24
    height = line_h * len(lines) + 24
    img = Image.new("RGB", (width, height), bg)
    draw = ImageDraw.Draw(img)
    for i, line in enumerate(lines):
        draw.text((12, 12 + i * line_h), line, font=font, fill=fg)
    return img


def encode(img, fmt):
    buf = io.BytesIO()
    img.save(buf, format=fmt)
    return buf.getvalue()


def levenshtein(a, b):
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        cur = [i]
        for j, cb in enumerate(b, 1):
            cur.append(min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (ca != cb)))
        prev = cur
    return prev[-1]


def norm(text):
    return "\n".join(" ".join(l.split()) for l in text.strip().split("\n") if l.strip())


def cer(truth, got):
    t, g = norm(truth), norm(got)
    return levenshtein(t, g) / max(1, len(t))


def indent_acc(truth, got):
    tl = [l for l in truth.split("\n") if l.strip()]
    gl = [l for l in got.rstrip("\n").split("\n") if l.strip()]
    if len(tl) != len(gl):
        return 0.0
    ok = sum(
        (len(a) - len(a.lstrip(" "))) == (len(b) - len(b.lstrip(" ")))
        for a, b in zip(tl, gl)
    )
    return ok / len(tl)


def tess(data, extra_env=None, psm="6", extra=()):
    env = dict(os.environ)
    env.update(extra_env or {})
    args = ["tesseract", "stdin", "stdout", "--oem", "1", "--psm", psm,
            "-l", "eng", "--dpi", "300", "-c", "preserve_interword_spaces=1", *extra]
    t0 = time.perf_counter()
    out = subprocess.run(args, input=data, capture_output=True, env=env, check=True)
    return out.stdout.decode(), (time.perf_counter() - t0) * 1000


def prep_gray(img, scale):
    g = ImageOps.grayscale(img)
    if statistics.median(g.get_flattened_data()) < 128:
        g = ImageOps.invert(g)
    if scale != 1:
        g = g.resize((g.width * scale, g.height * scale), Image.BILINEAR)
    return g


CONFIGS = {
    # name: (build image bytes, env, extra tesseract args)
    # omarchy-capture-text: grim PNG straight into tesseract, default threads.
    "omarchy-capture-text": (lambda im: encode(im, "PNG"), {}, ()),
    "v0.2 png@2x": (lambda im: encode(im.resize((im.width * 2, im.height * 2), Image.BILINEAR), "PNG"), {}, ()),
    "ppm@2x": (lambda im: encode(im.resize((im.width * 2, im.height * 2), Image.BILINEAR), "PPM"), {}, ()),
    "ppm@2x omp1": (lambda im: encode(im.resize((im.width * 2, im.height * 2), Image.BILINEAR), "PPM"), {"OMP_THREAD_LIMIT": "1"}, ()),
    "ppm@1x omp1": (lambda im: encode(im, "PPM"), {"OMP_THREAD_LIMIT": "1"}, ()),
    "pgm-norm@2x omp1 noinv": (lambda im: encode(prep_gray(im, 2), "PPM"), {"OMP_THREAD_LIMIT": "1"}, ("-c", "tessedit_do_invert=0")),
    "pgm-norm@1x omp1 noinv": (lambda im: encode(prep_gray(im, 1), "PPM"), {"OMP_THREAD_LIMIT": "1"}, ("-c", "tessedit_do_invert=0")),
}


def run_agent(binary, data):
    t0 = time.perf_counter()
    out = subprocess.run([binary, "--image", "-", "--stdout", "--no-ai"], input=data, capture_output=True,
                         env=dict(os.environ, NODAYSIDLE_OCR_DEBUG="1"), check=True)
    sys.stderr.write(out.stderr.decode())
    return out.stdout.decode(), (time.perf_counter() - t0) * 1000


def main():
    global FONT_PX
    ap = argparse.ArgumentParser()
    ap.add_argument("--agent", help="nodaysidle-ocr-agent binary to bench via --image - --stdout --no-ai")
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--only", help="comma-separated config names")
    ap.add_argument("--show", action="store_true", help="print recognised text")
    ap.add_argument("--font-px", type=int, default=FONT_PX, help="glyph size in px (19 = 14pt at scale 1)")
    args = ap.parse_args()
    FONT_PX = args.font_px

    rows = []
    configs = dict(CONFIGS)
    if args.only:
        configs = {k: v for k, v in configs.items() if k in args.only.split(",")}
    for sample, truth in SAMPLES.items():
        for theme in THEMES:
            img = render(truth, theme)
            for name, (build, env, extra) in configs.items():
                data = build(img)
                times, got = [], ""
                for _ in range(args.runs):
                    got, ms = tess(data, env, extra=extra)
                    times.append(ms)
                rows.append((name, sample, theme, statistics.median(times), cer(truth, got), indent_acc(truth, got)))
                if args.show:
                    print(f"--- {name} {sample} {theme}\n{got}")
            if args.agent:
                data = encode(img, "PPM")
                times = []
                for _ in range(args.runs):
                    got, ms = run_agent(args.agent, data)
                    times.append(ms)
                body = got.rstrip("\n")
                if body.startswith("```"):
                    body = "\n".join(body.split("\n")[1:-1])
                rows.append(("agent", sample, theme, statistics.median(times), cer(truth, body), indent_acc(truth, body)))
                if args.show:
                    print(f"--- agent {sample} {theme}\n{got}")

    print(f"{'config':26} {'sample':10} {'theme':5} {'ms':>6} {'CER':>6} {'indent':>6}")
    for r in rows:
        print(f"{r[0]:26} {r[1]:10} {r[2]:5} {r[3]:6.0f} {r[4]:6.3f} {r[5]:6.2f}")
    print("\nsummary (mean over samples x themes):")
    for name in list(configs) + (["agent"] if args.agent else []):
        sel = [r for r in rows if r[0] == name]
        print(f"{name:26} ms={statistics.mean(r[3] for r in sel):6.0f}  "
              f"CER={statistics.mean(r[4] for r in sel):.3f}  indent={statistics.mean(r[5] for r in sel):.2f}")


if __name__ == "__main__":
    sys.exit(main())
