//! Rebuild a text layout (indentation, alignment, blank lines) from tesseract's TSV word boxes.
//!
//! Tesseract's plain-text output drops leading whitespace, so code arrived flush-left
//! (fatal for Python, YAML and Makefiles). The TSV output keeps each word's pixel box.
//! On a monospace grid every word starts on a character column, so the column is
//! `round((left - leftmost) / advance)`, where the advance is the median spacing of
//! neighbouring words on a line divided by the characters between them.

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub line: (u32, u32, u32),
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub conf: f32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// Text with indentation, alignment spaces and blank lines restored.
    pub text: String,
    /// Same lines with single spaces and no indentation (for prose).
    pub plain: String,
    /// Mean tesseract word confidence, 0-100.
    pub mean_conf: f32,
    pub words: usize,
}

/// Parse `tesseract ... tsv` output into recognised words (level 5, non-empty text).
pub fn parse_tsv(tsv: &str) -> Vec<Word> {
    tsv.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.splitn(12, '\t').collect();
            if f.len() < 12 || f[0] != "5" {
                return None;
            }
            let text = f[11].trim();
            let conf: f32 = f[10].parse().ok()?;
            if text.is_empty() || conf < 0.0 {
                return None;
            }
            let n = |i: usize| f[i].parse::<i32>().ok();
            let u = |i: usize| f[i].parse::<u32>().ok();
            Some(Word {
                line: (u(2)?, u(3)?, u(4)?),
                left: n(6)?,
                top: n(7)?,
                width: n(8)?,
                height: n(9)?,
                conf,
                text: text.to_string(),
            })
        })
        .collect()
}

fn median_f32(values: &mut [f32]) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    Some(values[values.len() / 2])
}

fn chars(word: &Word) -> usize {
    word.text.chars().count()
}

/// Character advance in pixels, from neighbouring words on the same line.
fn char_advance(lines: &[Vec<&Word>]) -> Option<f32> {
    let mut ink: Vec<f32> = lines
        .iter()
        .flatten()
        .filter(|w| chars(w) >= 3)
        .map(|w| w.width as f32 / chars(w) as f32)
        .collect();
    let ink = median_f32(&mut ink).or_else(|| {
        let mut any: Vec<f32> = lines
            .iter()
            .flatten()
            .map(|w| w.width as f32 / chars(w).max(1) as f32)
            .collect();
        median_f32(&mut any)
    })?;

    let mut spacing: Vec<f32> = lines
        .iter()
        .flat_map(|line| line.windows(2))
        .map(|pair| (pair[1].left - pair[0].left) as f32 / (chars(pair[0]) + 1) as f32)
        .filter(|&adv| adv >= ink * 0.6 && adv <= ink * 1.6)
        .collect();
    if spacing.len() >= 2 {
        median_f32(&mut spacing)
    } else {
        Some(ink * 1.1)
    }
    .filter(|adv| *adv > 0.0)
}

pub fn reconstruct(words: &[Word]) -> Layout {
    let mut lines: Vec<Vec<&Word>> = Vec::new();
    for word in words {
        match lines.last_mut() {
            Some(line) if line[0].line == word.line => line.push(word),
            _ => lines.push(vec![word]),
        }
    }
    if lines.is_empty() {
        return Layout {
            text: String::new(),
            plain: String::new(),
            mean_conf: 0.0,
            words: 0,
        };
    }

    let advance = char_advance(&lines).unwrap_or(1.0);
    let leftmost = lines.iter().map(|l| l[0].left).min().unwrap_or(0);
    let tops: Vec<i32> = lines
        .iter()
        .map(|l| l.iter().map(|w| w.top).min().unwrap_or(0))
        .collect();
    let mut pitches: Vec<f32> = tops
        .windows(2)
        .map(|t| (t[1] - t[0]) as f32)
        .filter(|&d| d > 0.0)
        .collect();
    let pitch = median_f32(&mut pitches);

    let mut text = String::new();
    let mut plain = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            let mut breaks = 1;
            if let Some(p) = pitch {
                let gap = (tops[i] - tops[i - 1]) as f32;
                breaks += ((gap / p).round() as i32 - 1).clamp(0, 3) as usize;
            }
            for _ in 0..breaks {
                text.push('\n');
                plain.push('\n');
            }
        }
        let indent = (((line[0].left - leftmost) as f32 / advance).round() as i32).clamp(0, 200);
        text.extend(std::iter::repeat_n(' ', indent as usize));
        for (j, word) in line.iter().enumerate() {
            if j > 0 {
                let prev = line[j - 1];
                // Tesseract sometimes splits one token (`json.load(handle)`) into two words
                // whose ink nearly touches: no space between them.
                let ink_gap = (word.left - (prev.left + prev.width)) as f32;
                let gap = if ink_gap < advance * 0.45 {
                    0
                } else {
                    let columns = ((word.left - prev.left) as f32 / advance).round() as i32;
                    (columns - chars(prev) as i32).clamp(1, 80)
                };
                text.extend(std::iter::repeat_n(' ', gap as usize));
                if gap > 0 {
                    plain.push(' ');
                }
            }
            text.push_str(&word.text);
            plain.push_str(&word.text);
        }
    }

    let mean_conf = words.iter().map(|w| w.conf).sum::<f32>() / words.len() as f32;
    Layout {
        text,
        plain,
        mean_conf,
        words: words.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn indents(text: &str) -> Vec<usize> {
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.len() - l.trim_start().len())
            .collect()
    }

    #[test]
    fn parse_skips_structure_rows_and_empty_words() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   4\t1\t1\t1\t1\t0\t14\t15\t430\t21\t-1\t\n\
                   5\t1\t1\t1\t1\t1\t14\t18\t31\t18\t94.6\tpub\n\
                   5\t1\t1\t1\t1\t2\t59\t18\t20\t14\t93.1\t \n";
        let words = parse_tsv(tsv);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "pub");
        assert_eq!(words[0].line, (1, 1, 1));
    }

    #[test]
    fn restores_indentation_from_real_tesseract_boxes() {
        // rust_2x is excluded: tesseract drops the lone `}` lines at that scale, a
        // recognition miss that no layout pass can restore (bench/ocr_bench.py tracks it).
        for (sample, scales) in [("python", &["1x", "2x"][..]), ("rust", &["1x"][..])] {
            let truth = fixture(&format!("{sample}.txt"));
            for scale in scales {
                let layout = reconstruct(&parse_tsv(&fixture(&format!("{sample}_{scale}.tsv"))));
                assert_eq!(
                    indents(&layout.text),
                    indents(&truth),
                    "{sample} {scale}:\n{}",
                    layout.text
                );
            }
        }
    }

    #[test]
    fn prose_has_no_indent_and_single_spaces() {
        let layout = reconstruct(&parse_tsv(&fixture("prose_1x.tsv")));
        assert!(
            indents(&layout.text).iter().all(|&i| i == 0),
            "{}",
            layout.text
        );
        assert!(!layout.plain.contains("  "));
        assert!(layout.mean_conf > 80.0);
    }

    #[test]
    fn split_tokens_rejoin_and_real_spaces_stay() {
        let w = |left: i32, width: i32, text: &str| Word {
            line: (1, 1, 1),
            left,
            top: 10,
            width,
            height: 14,
            conf: 90.0,
            text: text.into(),
        };
        // 10 px advance: `json.load` (9 chars) then `(handle)` starting right after it.
        let words = [
            w(0, 88, "json.load"),
            w(91, 78, "(handle)"),
            w(180, 18, "as"),
            w(210, 8, "x"),
        ];
        let layout = reconstruct(&words);
        assert_eq!(layout.text, "json.load(handle) as x");
        assert_eq!(layout.plain, "json.load(handle) as x");
    }

    #[test]
    fn empty_input_gives_empty_layout() {
        let layout = reconstruct(&[]);
        assert!(layout.text.is_empty());
        assert_eq!(layout.words, 0);
    }
}
