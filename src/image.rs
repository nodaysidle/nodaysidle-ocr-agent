//! In-memory image preparation for tesseract.
//!
//! grim streams a binary PPM (no PNG encode/decode); `--image` files may also be
//! PNG, decoded with the `png` crate. Either way the image becomes an 8-bit
//! grayscale PGM with dark text on a light background (dark themes are
//! inverted once here, so tesseract can skip its per-line inverted retry), and
//! is upscaled 2x only when the text is small enough for that to help.
//! Measured in `bench/ocr_bench.py`: this halves tesseract time against
//! v0.2's PNG@2x path with the same character error rate.

/// Lines of ink shorter than this (px) are small text that gains accuracy from a 2x upscale.
/// Calibrated with bench/ocr_bench.py: JetBrains Mono at 14 px loses accuracy at 1x, 16 px does not.
pub const SMALL_TEXT_PX: usize = 16;

/// Lines this tall (zoomed text, slides) are shrunk: tesseract misreads glyphs
/// at 40 px and up and drops lone `}`/`|`; calibrated at 28, 40 and 56 px.
pub const LARGE_TEXT_PX: usize = 26;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    /// Bytes to hand to tesseract.
    pub data: Vec<u8>,
    /// How much the image was resized: 2 for small text, 1/k for very large text.
    pub scale: f32,
    /// The image was decoded and rewritten as dark-on-light grayscale.
    pub normalized: bool,
    /// The source had light text on a dark background and was inverted.
    pub inverted: bool,
    /// Light and dark backgrounds were normalised region by region.
    pub mixed: bool,
    /// False when the region is a flat colour: nothing to recognise.
    pub has_ink: bool,
    /// For tall regions: horizontal strips cut at blank rows, as `(top row, PGM)`,
    /// to recognise in parallel. Empty when `data` should be read whole.
    pub bands: Vec<(usize, Vec<u8>)>,
    /// Median height of text lines in source pixels, if any were found.
    pub line_px: Option<usize>,
}

fn next_token<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    loop {
        while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos < bytes.len() && bytes[*pos] == b'#' {
            while *pos < bytes.len() && bytes[*pos] != b'\n' {
                *pos += 1;
            }
            continue;
        }
        break;
    }
    let start = *pos;
    while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
    (start < *pos).then(|| &bytes[start..*pos])
}

fn parse_usize(token: Option<&[u8]>) -> Option<usize> {
    std::str::from_utf8(token?).ok()?.parse().ok()
}

struct PnmHeader {
    width: usize,
    height: usize,
    channels: usize,
    /// Offset of the first raster byte.
    raster: usize,
}

/// The header of a binary PPM (P6) or PGM (P5) with maxval 255.
fn pnm_header(bytes: &[u8]) -> Option<PnmHeader> {
    let mut pos = 0;
    let magic = next_token(bytes, &mut pos)?;
    let channels = match magic {
        b"P6" => 3,
        b"P5" => 1,
        _ => return None,
    };
    let width = parse_usize(next_token(bytes, &mut pos))?;
    let height = parse_usize(next_token(bytes, &mut pos))?;
    let maxval = parse_usize(next_token(bytes, &mut pos))?;
    if maxval != 255 || width == 0 || height == 0 {
        return None;
    }
    if bytes.get(pos) == Some(&b'\r') && bytes.get(pos + 1) == Some(&b'\n') {
        pos += 2;
    } else {
        pos += 1;
    }
    Some(PnmHeader {
        width,
        height,
        channels,
        raster: pos,
    })
}

/// Parse a binary PPM (P6) or PGM (P5) with maxval 255 into grayscale.
/// Returns `None` for anything else (PNG, JPEG...), which is then passed to tesseract untouched.
pub fn parse_pnm(bytes: &[u8]) -> Option<Gray> {
    let header = pnm_header(bytes)?;
    let (width, height, channels, pos) =
        (header.width, header.height, header.channels, header.raster);
    if !pixel_count_ok(width, height) {
        return None;
    }
    let len = width.checked_mul(height)?.checked_mul(channels)?;
    let raster = bytes.get(pos..pos.checked_add(len)?)?;
    let pixels = if channels == 1 {
        raster.to_vec()
    } else {
        raster
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| luma(p[0], p[1], p[2]))
            .collect()
    };
    Some(Gray {
        width,
        height,
        pixels,
    })
}

/// Whether `bytes` start like an image format tesseract (leptonica) reads.
pub fn looks_like_image(bytes: &[u8]) -> bool {
    const MAGIC: &[&[u8]] = &[
        b"\x89PNG",
        b"\xff\xd8\xff",
        b"GIF8",
        b"BM",
        b"II*\0",
        b"MM\0*",
        b"P1",
        b"P2",
        b"P3",
        b"P4",
        b"P5",
        b"P6",
    ];
    let webp = bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    webp || MAGIC.iter().any(|m| bytes.starts_with(m))
}

fn luma(r: u8, g: u8, b: u8) -> u8 {
    ((299 * r as u32 + 587 * g as u32 + 114 * b as u32) / 1000) as u8
}

pub const MAX_IMAGE_PIXELS: usize = 64_000_000;

fn pixel_count_ok(width: usize, height: usize) -> bool {
    width > 0
        && height > 0
        && width
            .checked_mul(height)
            .is_some_and(|pixels| pixels <= MAX_IMAGE_PIXELS)
}

/// Width and height of a PNG or PNM whose header declares more pixels than
/// `MAX_IMAGE_PIXELS`, read before any pixel is decoded.
pub fn oversized_dimensions(bytes: &[u8]) -> Option<(usize, usize)> {
    png_dimensions(bytes)
        .or_else(|| pnm_header(bytes).map(|h| (h.width, h.height)))
        .filter(|&(w, h)| w > 0 && h > 0 && !pixel_count_ok(w, h))
}

fn png_dimensions(bytes: &[u8]) -> Option<(usize, usize)> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?) as usize;
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?) as usize;
    Some((width, height))
}

/// Decode a PNG to 8-bit luma. Transparent pixels are composited onto white,
/// the usual page colour, so text on a transparent background keeps its contrast.
pub fn decode_png(bytes: &[u8]) -> Option<Gray> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if !pixel_count_ok(info.width as usize, info.height as usize) {
        return None;
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..frame.buffer_size()];
    let over_white = |v: u8, a: u8| ((v as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
    let pixels: Vec<u8> = match frame.color_type {
        png::ColorType::Grayscale => data.to_vec(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| over_white(p[0], p[1]))
            .collect(),
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| luma(p[0], p[1], p[2]))
            .collect(),
        png::ColorType::Rgba => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| over_white(luma(p[0], p[1], p[2]), p[3]))
            .collect(),
        png::ColorType::Indexed => return None,
    };
    let (width, height) = (frame.width as usize, frame.height as usize);
    (width > 0 && height > 0 && pixels.len() == width * height).then_some(Gray {
        width,
        height,
        pixels,
    })
}

fn histogram(pixels: &[u8]) -> [u64; 256] {
    let mut hist = [0u64; 256];
    for &p in pixels {
        hist[p as usize] += 1;
    }
    hist
}

fn median(hist: &[u64; 256], total: u64) -> u8 {
    let mut seen = 0;
    for (value, &count) in hist.iter().enumerate() {
        seen += count;
        if seen * 2 >= total {
            return value as u8;
        }
    }
    255
}

/// Otsu's threshold: the gray level that best separates ink from background.
fn otsu(hist: &[u64; 256], total: u64) -> u8 {
    let sum_all: f64 = hist
        .iter()
        .enumerate()
        .map(|(i, &c)| i as f64 * c as f64)
        .sum();
    let (mut sum_b, mut w_b) = (0f64, 0f64);
    let (mut best, mut best_var) = (0u8, -1f64);
    for (t, &count) in hist.iter().enumerate() {
        w_b += count as f64;
        if w_b == 0.0 {
            continue;
        }
        let w_f = total as f64 - w_b;
        if w_f == 0.0 {
            break;
        }
        sum_b += t as f64 * count as f64;
        let m_b = sum_b / w_b;
        let m_f = (sum_all - sum_b) / w_f;
        let var = w_b * w_f * (m_b - m_f) * (m_b - m_f);
        if var > best_var {
            best_var = var;
            best = t as u8;
        }
    }
    best
}

/// Vertical ink runs of this length or more are rules, borders, scrollbars or cursor columns.
const RULE_PX: usize = 96;

/// Per-row ink pixels belonging to text; vertical runs of `RULE_PX` or more
/// are ignored so a border does not make every row look like text.
pub fn text_ink_per_row(img: &Gray, threshold: u8) -> Vec<usize> {
    let (w, h) = (img.width, img.height);
    let mut per_row = vec![0usize; h];
    for x in 0..w {
        let mut y = 0;
        while y < h {
            if img.pixels[y * w + x] > threshold {
                y += 1;
                continue;
            }
            let start = y;
            while y < h && img.pixels[y * w + x] <= threshold {
                y += 1;
            }
            if y - start < RULE_PX {
                for count in &mut per_row[start..y] {
                    *count += 1;
                }
            }
        }
    }
    per_row
}

/// Median height of horizontal ink bands (text lines), ignoring 1-2 px rules.
pub fn text_line_height(img: &Gray, threshold: u8) -> Option<usize> {
    let mut runs = Vec::new();
    let mut run = 0usize;
    for ink in text_ink_per_row(img, threshold) {
        // A row that is nearly all "ink" is a rule or a selection bar, not glyphs.
        if ink > 0 && ink < img.width * 9 / 10 {
            run += 1;
        } else {
            if run >= 3 {
                runs.push(run);
            }
            run = 0;
        }
    }
    if run >= 3 {
        runs.push(run);
    }
    if runs.is_empty() {
        return None;
    }
    runs.sort_unstable();
    Some(runs[runs.len() / 2])
}

/// Shrinks both dimensions by `k`, averaging k×k blocks and dropping partial edges.
pub fn downscale(img: &Gray, k: usize) -> Gray {
    if k == 0 || img.width < k || img.height < k {
        return Gray {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        };
    }
    let (w, h) = (img.width / k, img.height / k);
    let area = (k * k) as u32;
    let mut out = Vec::with_capacity(w * h);
    for by in 0..h {
        for bx in 0..w {
            let mut sum = 0u32;
            for y in by * k..(by + 1) * k {
                let row = &img.pixels[y * img.width + bx * k..y * img.width + (bx + 1) * k];
                sum += row.iter().map(|&p| p as u32).sum::<u32>();
            }
            out.push(((sum + area / 2) / area) as u8);
        }
    }
    Gray {
        width: w,
        height: h,
        pixels: out,
    }
}

/// Bilinear 2x upscale (matches what `grim -s 2` produced on scale-1 outputs).
pub fn upscale2(img: &Gray) -> Gray {
    let (w, h) = (img.width, img.height);
    let (ow, oh) = (w * 2, h * 2);
    let mut out = vec![0u8; ow * oh];
    let px = |x: usize, y: usize| img.pixels[y * w + x] as u32;
    for oy in 0..oh {
        // Source coordinate (oy + 0.5) / 2 - 0.5 in quarter-pixel units is 2*oy - 1, clamped at 0.
        let sy4 = (oy * 2 + 1).saturating_sub(2) as u32;
        let y0 = (sy4 / 4) as usize;
        let fy = sy4 % 4;
        let y1 = (y0 + 1).min(h - 1);
        for ox in 0..ow {
            let sx4 = (ox * 2 + 1).saturating_sub(2) as u32;
            let x0 = (sx4 / 4) as usize;
            let fx = sx4 % 4;
            let x1 = (x0 + 1).min(w - 1);
            let top = px(x0, y0) * (4 - fx) + px(x1, y0) * fx;
            let bottom = px(x0, y1) * (4 - fx) + px(x1, y1) * fx;
            out[oy * ow + ox] = ((top * (4 - fy) + bottom * fy + 8) / 16) as u8;
        }
    }
    Gray {
        width: ow,
        height: oh,
        pixels: out,
    }
}

pub fn encode_pgm(img: &Gray) -> Vec<u8> {
    let mut out = format!("P5\n{} {}\n255\n", img.width, img.height).into_bytes();
    out.extend_from_slice(&img.pixels);
    out
}

const TILE: usize = 32;

/// Median grey of each `TILE`×`TILE` tile. Text covers well under half of a
/// tile, so the median is the background there.
fn tile_medians(img: &Gray) -> Vec<u8> {
    let mut out = Vec::new();
    for ty in (0..img.height).step_by(TILE) {
        for tx in (0..img.width).step_by(TILE) {
            let mut hist = [0u64; 256];
            let mut n = 0u64;
            for y in ty..(ty + TILE).min(img.height) {
                let row = &img.pixels[y * img.width..(y + 1) * img.width];
                for &p in &row[tx..(tx + TILE).min(img.width)] {
                    hist[p as usize] += 1;
                    n += 1;
                }
            }
            out.push(median(&hist, n));
        }
    }
    out
}

/// Grey halfway between dark and light regions; `None` when one polarity dominates.
fn mixed_background_cutoff(medians: &[u8]) -> Option<u8> {
    let (dark, light): (Vec<u8>, Vec<u8>) = medians.iter().partition(|&&m| m < 128);
    let minority = dark.len().min(light.len());
    if minority < 4 || minority * 50 < medians.len() {
        return None;
    }
    let mean = |v: &[u8]| v.iter().map(|&m| m as u64).sum::<u64>() / v.len() as u64;
    Some(((mean(&dark) + mean(&light)) / 2) as u8)
}

/// Invert dark regions so all text ends up dark-on-light; an integral-image mean tracks the boundary.
fn invert_dark_regions(img: &mut Gray, cutoff: u8) {
    const RADIUS: usize = 24;
    let (w, h) = (img.width, img.height);
    let mut integral = vec![0u64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row_sum = 0u64;
        for x in 0..w {
            row_sum += img.pixels[y * w + x] as u64;
            integral[(y + 1) * (w + 1) + x + 1] = integral[y * (w + 1) + x + 1] + row_sum;
        }
    }
    for y in 0..h {
        let (y0, y1) = (y.saturating_sub(RADIUS), (y + RADIUS + 1).min(h));
        for x in 0..w {
            let (x0, x1) = (x.saturating_sub(RADIUS), (x + RADIUS + 1).min(w));
            let sum = integral[y1 * (w + 1) + x1] + integral[y0 * (w + 1) + x0]
                - integral[y0 * (w + 1) + x1]
                - integral[y1 * (w + 1) + x0];
            let area = ((y1 - y0) * (x1 - x0)) as u64;
            if sum < cutoff as u64 * area {
                let p = &mut img.pixels[y * w + x];
                *p = 255 - *p;
            }
        }
    }
}

fn no_ink() -> Prepared {
    Prepared {
        data: Vec::new(),
        scale: 1.0,
        normalized: false,
        inverted: false,
        mixed: false,
        has_ink: false,
        line_px: None,
        bands: Vec::new(),
    }
}

/// Prepare captured bytes for OCR. Non-PNM/PNG input passes through unchanged.
pub fn prepare(bytes: &[u8]) -> Prepared {
    // The pipeline rejects these first with a clear error; never decode one here.
    // A PNG header declaring zero width or height has nothing to read either.
    if oversized_dimensions(bytes).is_some()
        || png_dimensions(bytes).is_some_and(|(w, h)| !pixel_count_ok(w, h))
    {
        return no_ink();
    }
    let Some(mut img) = parse_pnm(bytes).or_else(|| decode_png(bytes)) else {
        return Prepared {
            data: bytes.to_vec(),
            scale: 1.0,
            normalized: false,
            inverted: false,
            mixed: false,
            has_ink: true,
            line_px: None,
            bands: Vec::new(),
        };
    };

    let total = img.pixels.len() as u64;
    let hist = histogram(&img.pixels);
    let (lo, hi) = (
        hist.iter().position(|&c| c > 0).unwrap_or(0),
        hist.iter().rposition(|&c| c > 0).unwrap_or(0),
    );
    if hi - lo < 24 {
        return no_ink();
    }

    // After this, text is dark on a light background everywhere, and `threshold`
    // separates ink (at or below it) from background.
    let (inverted, mixed, threshold) = match mixed_background_cutoff(&tile_medians(&img)) {
        Some(cutoff) => {
            invert_dark_regions(&mut img, cutoff);
            (true, true, otsu(&histogram(&img.pixels), total))
        }
        None if median(&hist, total) < 128 => {
            for p in img.pixels.iter_mut() {
                *p = 255 - *p;
            }
            // Mirror the threshold; ink is now everything at or below it.
            (true, false, (255 - otsu(&hist, total)).saturating_sub(1))
        }
        None => (false, false, otsu(&hist, total)),
    };

    let line_px = text_line_height(&img, threshold);
    let scale = match line_px {
        Some(h) if h < SMALL_TEXT_PX => {
            img = upscale2(&img);
            2.0
        }
        // A "line" taller than half the region is a measurement gone wrong (an image,
        // a filled box), not text to shrink.
        Some(h) if h >= LARGE_TEXT_PX && h * 2 <= img.height => {
            // Bring the line height to roughly 14-21 px, where tesseract reads best.
            let k = h.div_ceil(24).clamp(2, 6);
            if img.width >= k {
                img = downscale(&img, k);
                1.0 / k as f32
            } else {
                1.0
            }
        }
        _ => 1.0,
    };

    let bands = line_px
        .map(|h| {
            band_cuts(
                &img,
                threshold,
                ((h as f32 * scale) as usize).max(4),
                max_bands(),
            )
        })
        .unwrap_or_default()
        .windows(2)
        .map(|w| (w[0], encode_rows(&img, w[0], w[1])))
        .collect();

    Prepared {
        data: encode_pgm(&img),
        scale,
        normalized: true,
        inverted,
        mixed,
        has_ink: true,
        line_px,
        bands,
    }
}

/// Up to 6 parallel tesseract processes: past that, model loading per process
/// outweighs the split (bench: a 1270x1398 terminal, 3.5 s whole, 1.0 s in 4 bands).
fn max_bands() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(6)
}

/// Split a tall image in the middle of blank gaps; returns 0..height boundaries or nothing.
pub fn band_cuts(img: &Gray, threshold: u8, line_px: usize, max_bands: usize) -> Vec<usize> {
    let h = img.height;
    let lines = h / (line_px + line_px / 4).max(1);
    let bands = (lines / 8).min(max_bands);
    if bands < 2 {
        return Vec::new();
    }
    // Blank gaps between text lines: (first row, past-the-end row).
    let mut gaps: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    // Borders and dividers run through every row; cutting across them is harmless.
    for (y, ink) in text_ink_per_row(img, threshold).into_iter().enumerate() {
        let blank = ink == 0;
        match (blank, start) {
            (true, None) => start = Some(y),
            (false, Some(s)) => {
                gaps.push((s, y));
                start = None;
            }
            _ => {}
        }
    }
    let mut cuts = vec![0];
    let window = h / bands / 3;
    for i in 1..bands {
        let ideal = h * i / bands;
        let best = gaps
            .iter()
            .filter(|(a, b)| *a > 0 && *b < h && b - a >= 2)
            .map(|(a, b)| (a + b) / 2)
            .filter(|mid| mid.abs_diff(ideal) <= window)
            .min_by_key(|mid| mid.abs_diff(ideal));
        if let Some(cut) = best {
            if cut > *cuts.last().unwrap_or(&0) + line_px * 2 {
                cuts.push(cut);
            }
        }
    }
    if cuts.len() < 2 {
        return Vec::new();
    }
    cuts.push(h);
    cuts
}

fn encode_rows(img: &Gray, top: usize, bottom: usize) -> Vec<u8> {
    let mut out = format!("P5\n{} {}\n255\n", img.width, bottom - top).into_bytes();
    out.extend_from_slice(&img.pixels[top * img.width..bottom * img.width]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ppm(width: usize, height: usize, rgb: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let mut out = format!("P6\n# grim\n{width} {height}\n255\n").into_bytes();
        for y in 0..height {
            for x in 0..width {
                out.extend_from_slice(&rgb(x, y));
            }
        }
        out
    }

    /// Light-on-dark "text": two bands of `band` px tall stripes.
    fn dark_theme_lines(band: usize) -> Vec<u8> {
        ppm(60, band * 5, |x, y| {
            let in_band = (band..band * 2).contains(&y) || (band * 3..band * 4).contains(&y);
            if in_band && x % 3 == 0 {
                [214, 218, 232]
            } else {
                [17, 17, 27]
            }
        })
    }

    #[test]
    fn parses_ppm_with_comment_to_luma() {
        let img = parse_pnm(&ppm(
            2,
            1,
            |x, _| if x == 0 { [255, 0, 0] } else { [0, 0, 255] },
        ))
        .unwrap();
        assert_eq!((img.width, img.height), (2, 1));
        assert_eq!(img.pixels, vec![76, 29]);
    }

    #[test]
    fn rejects_non_pnm_and_truncated() {
        assert!(parse_pnm(b"\x89PNG\r\n\x1a\n").is_none());
        assert!(parse_pnm(b"P6\n10 10\n255\nshort").is_none());
        assert!(parse_pnm(b"P6\n0 10\n255\n").is_none());
        assert!(parse_pnm(b"P6\n99999999999 99999999999\n255\n").is_none());
    }

    #[test]
    fn pnm_crlf_header_keeps_the_first_raster_byte() {
        let img = parse_pnm(b"P5\r\n1 1\r\n255\r\n\x00").unwrap();
        assert_eq!(img.pixels, vec![0]);
    }

    #[test]
    fn oversized_png_headers_are_rejected_before_decoding() {
        assert!(pixel_count_ok(100, 100));
        assert!(!pixel_count_ok(0, 1));
        assert!(!pixel_count_ok(10_000, 10_000));
        let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        header.extend_from_slice(&100_000u32.to_be_bytes());
        header.extend_from_slice(&100_000u32.to_be_bytes());
        assert_eq!(png_dimensions(&header), Some((100_000, 100_000)));
        assert!(!prepare(&header).has_ink);
    }

    #[test]
    fn unknown_formats_pass_through() {
        let jpeg = b"\xff\xd8\xff\xe0rest".to_vec();
        let prepared = prepare(&jpeg);
        assert_eq!(prepared.data, jpeg);
        assert!(prepared.has_ink);
        assert!(!prepared.normalized);
    }

    fn encode_png(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(data).unwrap();
        out
    }

    #[test]
    fn image_magic_is_recognised() {
        assert!(looks_like_image(b"\x89PNG\r\n"));
        assert!(looks_like_image(b"\xff\xd8\xff\xe0"));
        assert!(looks_like_image(b"RIFF\0\0\0\0WEBPVP8 "));
        assert!(!looks_like_image(b"hello\n"));
        assert!(!looks_like_image(b""));
    }

    #[test]
    fn png_decodes_to_luma_like_ppm() {
        let rgb: Vec<u8> = (0..12).flat_map(|i| [i * 20, 255 - i * 20, 7]).collect();
        let from_png = decode_png(&encode_png(4, 3, png::ColorType::Rgb, &rgb)).unwrap();
        let mut ppm = b"P6\n4 3\n255\n".to_vec();
        ppm.extend_from_slice(&rgb);
        assert_eq!(from_png.pixels, parse_pnm(&ppm).unwrap().pixels);
        assert_eq!((from_png.width, from_png.height), (4, 3));
    }

    #[test]
    fn transparent_png_pixels_become_white() {
        let rgba = [0, 0, 0, 255, 0, 0, 0, 0];
        let img = decode_png(&encode_png(2, 1, png::ColorType::Rgba, &rgba)).unwrap();
        assert_eq!(img.pixels, vec![0, 255]);
    }

    #[test]
    fn png_input_is_normalized() {
        let rgb: Vec<u8> = (0..40 * 40)
            .flat_map(|i| if i % 7 == 0 { [220; 3] } else { [20; 3] })
            .collect();
        assert!(prepare(&encode_png(40, 40, png::ColorType::Rgb, &rgb)).normalized);
    }

    #[test]
    fn mixed_light_and_dark_regions_both_become_dark_on_light() {
        // Top half: light page with dark text rows. Bottom half: dark code block with light text.
        let img = ppm(160, 160, |x, y| {
            let text = (y % 16) < 6 && x % 8 < 5;
            match (y < 80, text) {
                (true, false) => [240; 3],
                (true, true) => [20; 3],
                (false, false) => [17, 17, 27],
                (false, true) => [214, 218, 232],
            }
        });
        let prepared = prepare(&img);
        assert!(prepared.inverted && prepared.mixed);
        let out = parse_pnm(&prepared.data).unwrap();
        let half = |rows: std::ops::Range<usize>| -> Vec<u8> {
            rows.flat_map(|y| out.pixels[y * out.width..(y + 1) * out.width].to_vec())
                .collect()
        };
        let s = prepared.scale as usize;
        // Rows clear of the boundary (the local window reaches 24 px across it).
        for part in [half(0..40 * s), half(120 * s..160 * s)] {
            let light = part.iter().filter(|&&p| p > 128).count();
            assert!(light * 10 > part.len() * 6, "background must be light");
            assert!(part.iter().any(|&p| p < 64), "ink must be dark");
        }
    }

    #[test]
    fn single_theme_images_do_not_take_the_mixed_path() {
        let medians = vec![240u8; 100];
        assert_eq!(mixed_background_cutoff(&medians), None);
        let mut few_dark = vec![240u8; 100];
        few_dark[..3].fill(20); // a dark button or two is not a dark region
        assert_eq!(mixed_background_cutoff(&few_dark), None);
        let mut half = vec![240u8; 100];
        half[..50].fill(20);
        assert_eq!(mixed_background_cutoff(&half), Some(130));
    }

    #[test]
    fn flat_region_has_no_ink() {
        let prepared = prepare(&ppm(40, 40, |_, _| [30, 30, 40]));
        assert!(!prepared.has_ink);
    }

    #[test]
    fn dark_theme_is_inverted_and_small_text_upscaled() {
        let prepared = prepare(&dark_theme_lines(10));
        assert!(prepared.inverted);
        assert_eq!(prepared.line_px, Some(10));
        assert_eq!(prepared.scale, 2.0);
        let out = parse_pnm(&prepared.data).unwrap();
        assert_eq!((out.width, out.height), (120, 100));
        // Background became light.
        assert!(out.pixels[0] > 200);
    }

    fn text_rows(lines: usize, line_h: usize, gap: usize) -> Gray {
        let width = 50;
        let height = lines * (line_h + gap);
        let pixels = (0..height)
            .flat_map(|y| {
                let ink = y % (line_h + gap) < line_h;
                (0..width).map(move |x| if ink && x % 4 == 0 { 0 } else { 255 })
            })
            .collect();
        Gray {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn vertical_rules_do_not_merge_text_lines() {
        // Regression: a pane border through every row read as one 330 px line,
        // the image was shrunk 14x, and nothing was recognised.
        let mut img = text_rows(20, 16, 6);
        for y in 0..img.height {
            img.pixels[y * img.width + 47] = 0;
        }
        assert_eq!(text_line_height(&img, 128), Some(16));
        let cuts = band_cuts(&text_rows(64, 16, 6), 128, 16, 4);
        let mut ruled = text_rows(64, 16, 6);
        for y in 0..ruled.height {
            ruled.pixels[y * ruled.width + 49] = 0;
        }
        assert_eq!(band_cuts(&ruled, 128, 16, 4), cuts);
    }

    #[test]
    fn tall_regions_are_cut_only_in_blank_gaps() {
        let img = text_rows(64, 16, 6); // 64 lines, 22 px pitch
        let cuts = band_cuts(&img, 128, 16, 4);
        assert_eq!(cuts.len(), 5, "{cuts:?}");
        assert_eq!((cuts[0], cuts[4]), (0, img.height));
        for &c in &cuts[1..4] {
            assert!(c % 22 >= 16, "cut {c} lands inside a text line");
        }
        assert!(cuts.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn short_regions_and_single_core_stay_whole() {
        assert!(band_cuts(&text_rows(12, 16, 6), 128, 16, 6).is_empty());
        assert!(band_cuts(&text_rows(64, 16, 6), 128, 16, 1).is_empty());
        // No blank rows at all: never cut.
        let solid = Gray {
            width: 10,
            height: 2000,
            pixels: vec![0; 20_000],
        };
        assert!(band_cuts(&solid, 128, 16, 6).is_empty());
    }

    #[test]
    fn normal_text_keeps_native_size() {
        let prepared = prepare(&dark_theme_lines(24));
        assert_eq!(prepared.line_px, Some(24));
        assert_eq!(prepared.scale, 1.0);
    }

    #[test]
    fn very_large_text_is_shrunk_toward_twenty_px_lines() {
        let prepared = prepare(&dark_theme_lines(40));
        assert_eq!(prepared.line_px, Some(40));
        assert_eq!(prepared.scale, 0.5);
        let out = parse_pnm(&prepared.data).unwrap();
        assert_eq!((out.width, out.height), (30, 100));

        let prepared = prepare(&dark_theme_lines(72));
        assert_eq!(prepared.scale, 1.0 / 3.0);
    }

    #[test]
    fn downscale_averages_blocks_and_drops_partial_edges() {
        let img = Gray {
            width: 5,
            height: 2,
            pixels: vec![0, 100, 200, 255, 9, 100, 200, 255, 255, 9],
        };
        let out = downscale(&img, 2);
        assert_eq!((out.width, out.height), (2, 1));
        assert_eq!(out.pixels, vec![100, 241]);
    }

    #[test]
    fn upscale_preserves_flat_and_interpolates_edges() {
        let img = Gray {
            width: 2,
            height: 1,
            pixels: vec![0, 200],
        };
        let up = upscale2(&img);
        assert_eq!((up.width, up.height), (4, 2));
        assert_eq!(up.pixels[0], 0);
        assert_eq!(up.pixels[3], 200);
        assert!(up.pixels[1] > 0 && up.pixels[1] < up.pixels[2]);
    }
}
