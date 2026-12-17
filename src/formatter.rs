use crate::layout::Layout;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentKind {
    Code(String), // Language hint ("" = unknown language)
    Diagnostic,   // Error/stack trace
    Prose,        // Natural language
}

impl ContentKind {
    /// Short label for notifications.
    pub fn label(&self) -> String {
        match self {
            Self::Code(lang) if lang.is_empty() || lang == "text" => "code".to_string(),
            Self::Code(lang) => format!("{lang} code"),
            Self::Diagnostic => "error output".to_string(),
            Self::Prose => "text".to_string(),
        }
    }
}

pub struct CodeFormatter;

impl CodeFormatter {
    pub fn format(raw_text: &str) -> (String, ContentKind) {
        let cleaned = Self::clean_whitespace(raw_text);
        let kind = Self::detect_kind(&cleaned);
        Self::format_cleaned(&cleaned, kind)
    }

    pub fn format_with_kind(raw_text: &str, kind: ContentKind) -> (String, ContentKind) {
        let cleaned = Self::clean_whitespace(raw_text);
        Self::format_cleaned(&cleaned, kind)
    }

    /// Format recognised text: code keeps the rebuilt indentation, prose gets plain lines.
    /// `kind` overrides detection (from `--raw` or the Liquid classifier).
    pub fn format_layout(layout: &Layout, kind: Option<ContentKind>) -> (String, ContentKind) {
        let kind = kind.unwrap_or_else(|| Self::detect_kind(&layout.text));
        let source = match kind {
            ContentKind::Prose => &layout.plain,
            _ => &layout.text,
        };
        Self::format_with_kind(source, kind)
    }

    fn format_cleaned(cleaned: &str, kind: ContentKind) -> (String, ContentKind) {
        match &kind {
            ContentKind::Code(lang) => {
                let code = Self::fix_code_glyphs(cleaned);
                (Self::fence(&code, lang), kind)
            }
            ContentKind::Diagnostic => (
                Self::fence(&Self::fix_diagnostic_glyphs(cleaned), "text"),
                kind,
            ),
            ContentKind::Prose => (cleaned.to_string(), kind),
        }
    }

    /// Wrap in a Markdown fence longer than any backtick run inside the text.
    fn fence(body: &str, lang: &str) -> String {
        let mut longest = 0;
        let mut run = 0;
        for c in body.chars() {
            run = if c == '`' { run + 1 } else { 0 };
            longest = longest.max(run);
        }
        let ticks = "`".repeat(longest.max(2) + 1);
        format!("{ticks}{lang}\n{body}\n{ticks}")
    }

    /// Undo substitutions OCR makes in code: curly quotes, dashes that were `->`
    /// (spaced) or `--` (option prefix), and lone closing braces read as `¥`.
    fn fix_code_glyphs(code: &str) -> String {
        code.lines()
            .map(|line| {
                let trimmed = line.trim();
                if matches!(trimmed, "¥" | "}¥" | "¥}") {
                    let indent = &line[..line.len() - line.trim_start().len()];
                    return format!("{indent}}}");
                }
                Self::fix_line_glyphs(line)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn fix_line_glyphs(line: &str) -> String {
        let mut out = String::with_capacity(line.len());
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            match c {
                '“' | '”' | '„' => out.push('"'),
                '‘' | '’' => out.push('\''),
                '—' | '–' => {
                    let prev = i.checked_sub(1).map(|j| chars[j]);
                    let next = chars.get(i + 1).copied();
                    let spaced = prev.is_none_or(char::is_whitespace)
                        && next.is_none_or(char::is_whitespace);
                    if spaced {
                        out.push_str("->");
                        // The layout reserved one column for the dash; `->` takes two.
                        if next == Some(' ') && chars.get(i + 2) == Some(&' ') {
                            i += 1;
                        }
                    } else if next.is_some_and(char::is_alphanumeric) {
                        out.push_str("--");
                    } else {
                        out.push('-');
                    }
                }
                _ => out.push(c),
            }
            i += 1;
        }
        out
    }

    /// rustc's `  --> src/main.rs:14:21` pointer often comes back as `  —   src/...`.
    fn fix_diagnostic_glyphs(text: &str) -> String {
        text.lines()
            .map(|line| {
                let body = line.trim_start();
                let indent = &line[..line.len() - body.len()];
                let dashes: String = body
                    .chars()
                    .take_while(|c| matches!(c, '—' | '–' | '-' | '>'))
                    .collect();
                let rest = body[dashes.len()..].trim_start();
                let is_location = rest
                    .split_whitespace()
                    .next()
                    .is_some_and(|p| p.matches(':').count() >= 2 && p.contains('.'));
                let damaged = dashes.contains(['—', '–']) || dashes == "->" || dashes == "--";
                if damaged && is_location {
                    format!("{indent}--> {rest}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn clean_whitespace(text: &str) -> String {
        let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
        lines.join("\n").trim_matches('\n').to_string()
    }

    fn has_line_prefix(lines: &[&str], prefixes: &[&str]) -> bool {
        lines.iter().any(|l| {
            let t = l.trim_start();
            prefixes.iter().any(|p| t.starts_with(p))
        })
    }

    fn is_ident(s: &str) -> bool {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    }

    fn is_yaml_line(line: &str) -> bool {
        let t = line.trim_start();
        if t.starts_with("- ") || t.starts_with('#') {
            return true;
        }
        match t.split_once(':') {
            Some((key, rest)) => Self::is_ident(key) && (rest.is_empty() || rest.starts_with(' ')),
            None => false,
        }
    }

    fn is_toml_table(line: &str) -> bool {
        let t = line.trim();
        t.len() > 2
            && t.starts_with('[')
            && t.ends_with(']')
            && Self::is_ident(t.trim_matches(['[', ']']))
    }

    fn is_toml_assignment(line: &str) -> bool {
        line.split_once(" = ")
            .is_some_and(|(key, _)| Self::is_ident(key.trim()))
    }

    fn looks_like_sql(lines: &[&str]) -> bool {
        let first = lines
            .iter()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .unwrap_or("");
        let joined = lines.join(" ");
        let upper_stmt = [
            "SELECT ",
            "INSERT INTO ",
            "UPDATE ",
            "DELETE FROM ",
            "CREATE TABLE ",
            "WITH ",
            "ALTER TABLE ",
        ]
        .iter()
        .any(|kw| first.starts_with(kw));
        let upper_clause = [
            " FROM ", " VALUES", " SET ", " WHERE ", " AS (", " (", " ADD ",
        ]
        .iter()
        .any(|kw| joined.contains(kw));
        let lower = first.starts_with("select * from ") || first.starts_with("select count(");
        (upper_stmt && upper_clause) || lower
    }

    /// `(a, b) => …`, `(x => …`, `= x => …`: an arrow after a parameter list or a lone parameter.
    fn has_js_arrow(line: &str) -> bool {
        line.match_indices("=>").any(|(at, _)| {
            let before = line[..at].trim_end();
            let param =
                before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '$');
            before.ends_with(')')
                || (param.len() < before.len() && param.trim_end().ends_with(['(', '=', ',']))
        })
    }

    /// `import os`, `import a.b as c, d`: every comma-separated part is `name [as name]`.
    fn is_py_import(line: &str) -> bool {
        line.trim().strip_prefix("import ").is_some_and(|rest| {
            rest.split(',').all(
                |part| match part.split_whitespace().collect::<Vec<_>>()[..] {
                    [name] => Self::is_ident(name),
                    [name, "as", alias] => Self::is_ident(name) && Self::is_ident(alias),
                    _ => false,
                },
            )
        })
    }

    pub fn detect_kind(text: &str) -> ContentKind {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return ContentKind::Prose;
        }
        let lines: Vec<&str> = trimmed.lines().collect();
        let code = |lang: &str| ContentKind::Code(lang.to_string());

        // 1. Compiler diagnostics and stack traces (anchored markers)
        if lines.iter().any(|l| {
            let t = l.trim_start();
            t.contains("error[E")
                || t.contains("Traceback (most recent call last):")
                || t.contains("Exception in thread")
                || t.contains("FAILED (")
                || t.starts_with("FATAL:")
                || t.starts_with("panic:")
                || t.contains("panicked at")
                || t.contains("SIGSEGV")
                || t.contains("undefined reference to `")
                || t.contains("Undefined reference to `")
                || (t.starts_with("goroutine ") && t.ends_with(':'))
                || (t.starts_with("at ") && t.contains(".java:"))
        }) {
            return ContentKind::Diagnostic;
        }

        // 2. JSON
        if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']')))
            && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
        {
            return code("json");
        }

        // 3. C / C++ (before TypeScript: `#include` and `template` lines are unambiguous)
        if Self::has_line_prefix(
            &lines,
            &[
                "#include <",
                "#include \"",
                "int main(",
                "template <",
                "template<",
            ],
        ) {
            return code("cpp");
        }

        // 4. Go (before TypeScript/Rust: `func` and `package` lines)
        let go_package = lines.iter().any(|l| {
            l.trim()
                .strip_prefix("package ")
                .is_some_and(|name| Self::is_ident(name) && !name.contains('.'))
        });
        let go_func = Self::has_line_prefix(&lines, &["func "]) && trimmed.contains('{');
        if go_package || go_func || (trimmed.contains(":= ") && trimmed.contains("err != nil")) {
            return code("go");
        }

        // 5a. Shell `export NAME=value` (before TypeScript, which also has `export`)
        let shell_export = lines.iter().any(|l| {
            l.trim_start()
                .strip_prefix("export ")
                .and_then(|rest| rest.split_once('='))
                .is_some_and(|(name, _)| Self::is_ident(name))
        });
        if shell_export {
            return code("bash");
        }

        // 5b. Rust `match` arms and consts look like TypeScript, so unambiguous items go first
        if Self::has_line_prefix(
            &lines,
            &[
                "fn ",
                "pub fn ",
                "async fn ",
                "pub async fn ",
                "impl ",
                "impl<",
                "#[derive(",
                "let mut ",
            ],
        ) && (trimmed.contains('{') || trimmed.contains("::"))
            || lines.iter().any(|l| {
                let t = l.trim();
                t.starts_with("match ") && t.ends_with('{')
            })
        {
            return code("rust");
        }

        // 5. TypeScript / JavaScript before Python (handles `import { ... } from '...'`)
        let has_js_import =
            Self::has_line_prefix(&lines, &["import {", "import * as ", "import type "])
                && trimmed.contains(" from ")
                || lines.iter().any(|l| {
                    l.trim_start().starts_with("import ")
                        && (l.contains(" from '") || l.contains(" from \""))
                });
        let has_js_decl =
            Self::has_line_prefix(
                &lines,
                &[
                    "const ",
                    "function ",
                    "export const ",
                    "export function ",
                    "export default ",
                    "export class ",
                    "export interface ",
                    "export type ",
                    "export async ",
                    "export {",
                    "interface ",
                ],
            ) && (trimmed.contains('=') || trimmed.contains('{') || trimmed.contains('('))
                || lines.iter().any(|l| {
                    l.trim_start()
                        .strip_prefix("type ")
                        .and_then(|rest| rest.split_once('='))
                        .is_some_and(|(name, _)| {
                            Self::is_ident(name.split('<').next().unwrap_or("").trim())
                        })
                });
        if has_js_import
            || has_js_decl
            || trimmed.contains("console.log(")
            || lines.iter().any(|l| Self::has_js_arrow(l))
        {
            return code("typescript");
        }

        // 6. Python before Rust (handles Python 3.10+ `match`/`case` inside `def`)
        let has_py_def = lines.iter().any(|l| {
            let t = l.trim();
            let def = t.starts_with("def ") || t.starts_with("async def ");
            (def && t.contains('(') && (t.contains("):") || t.contains(") ->")))
                || (t.starts_with("class ") && t.ends_with(':'))
        });
        let has_py_import = (lines.iter().any(|l| Self::is_py_import(l))
            && (lines.len() >= 2 || trimmed.contains(" as ")))
            || (Self::has_line_prefix(&lines, &["from "]) && trimmed.contains(" import "));
        let has_py_ctrl = Self::has_line_prefix(&lines, &["elif "]) && trimmed.contains(':');
        if has_py_def || has_py_import || has_py_ctrl || trimmed.contains("__init__") {
            return code("python");
        }

        // 7. Rust
        let has_rust_decl = Self::has_line_prefix(
            &lines,
            &[
                "fn ",
                "pub fn ",
                "async fn ",
                "pub async fn ",
                "impl ",
                "struct ",
                "pub struct ",
                "enum ",
                "pub enum ",
                "let mut ",
                "use ",
                "mod ",
                "pub mod ",
            ],
        );
        let has_rust_sym = trimmed.contains("->")
            || trimmed.contains("::")
            || trimmed.contains("Result<")
            || trimmed.contains("Option<")
            || trimmed.contains("println!(");
        if (has_rust_decl && (has_rust_sym || (trimmed.contains('{') && trimmed.contains('}'))))
            || trimmed.contains("println!(")
        {
            return code("rust");
        }

        // 8. SQL
        if Self::looks_like_sql(&lines) {
            return code("sql");
        }

        // 9. Shell commands (anchored)
        let has_shell_prompt = Self::has_line_prefix(&lines, &["$ ", "#!/"]);
        let has_shell_cmd = Self::has_line_prefix(
            &lines,
            &[
                "sudo ",
                "cargo ",
                "pacman ",
                "npm ",
                "git ",
                "yay ",
                "docker ",
                "curl ",
                "systemctl ",
            ],
        ) && (lines.len() >= 2
            || trimmed.contains(" && ")
            || trimmed.contains(" | ")
            || trimmed.contains("--"));
        if has_shell_prompt || has_shell_cmd {
            return code("bash");
        }

        // 10. TOML and YAML (structured config: need several lines that all fit)
        let content: Vec<&str> = lines
            .iter()
            .copied()
            .filter(|l| !l.trim().is_empty())
            .collect();
        if content.len() >= 2 {
            let tables = content.iter().filter(|l| Self::is_toml_table(l)).count();
            let assigns = content
                .iter()
                .filter(|l| Self::is_toml_assignment(l))
                .count();
            if tables >= 1 && assigns >= 1 && tables + assigns == content.len() {
                return code("toml");
            }
            let yaml = content.iter().filter(|l| Self::is_yaml_line(l)).count();
            let keys = content
                .iter()
                .filter(|l| {
                    l.trim_start()
                        .split_once(':')
                        .is_some_and(|(k, _)| Self::is_ident(k))
                })
                .count();
            if keys >= 2 && yaml * 10 >= content.len() * 9 {
                return code("yaml");
            }
        }

        // Fallback: structural code density
        let structural_chars = trimmed
            .chars()
            .filter(|&c| c == '{' || c == '}' || c == ';')
            .count();
        if structural_chars >= 2 && lines.len() >= 2 {
            return code("text");
        }

        ContentKind::Prose
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_exports_are_bash_and_js_exports_stay_typescript() {
        let bash = ContentKind::Code("bash".into());
        let ts = ContentKind::Code("typescript".into());
        assert_eq!(
            CodeFormatter::detect_kind("export GITHUB_TOKEN=abc\nexport PATH=$PATH:/x"),
            bash
        );
        assert_eq!(CodeFormatter::detect_kind("export const x = 1;"), ts);
        assert_eq!(
            CodeFormatter::detect_kind("export default function App() {}"),
            ts
        );
        assert_eq!(CodeFormatter::detect_kind("export { a, b };"), ts);
    }

    #[test]
    fn code_glyph_fixes() {
        assert_eq!(
            CodeFormatter::fix_code_glyphs("fn f(x: u8) — u32 { “a” ‘b’ }"),
            "fn f(x: u8) -> u32 { \"a\" 'b' }"
        );
        assert_eq!(
            CodeFormatter::fix_code_glyphs("cargo test —offline"),
            "cargo test --offline"
        );
        assert_eq!(
            CodeFormatter::fix_code_glyphs("fn f() —  u32 {"),
            "fn f() -> u32 {"
        );
        assert_eq!(
            CodeFormatter::fix_code_glyphs("    if x {\n    ¥\n¥"),
            "    if x {\n    }\n}"
        );
    }

    #[test]
    fn diagnostic_pointer_arrow_restored() {
        assert_eq!(
            CodeFormatter::fix_diagnostic_glyphs("error[E0308]: x\n  —   src/main.rs:14:21\n   |"),
            "error[E0308]: x\n  --> src/main.rs:14:21\n   |"
        );
        assert_eq!(
            CodeFormatter::fix_diagnostic_glyphs("  --> src/a.rs:1:2"),
            "  --> src/a.rs:1:2"
        );
        assert_eq!(
            CodeFormatter::fix_diagnostic_glyphs("  ->  src/a.rs:1:2"),
            "  --> src/a.rs:1:2"
        );
        // A Markdown bullet is not a damaged arrow.
        assert_eq!(
            CodeFormatter::fix_diagnostic_glyphs("- notes.md:1:2"),
            "- notes.md:1:2"
        );
    }

    #[test]
    fn fence_outgrows_inner_backticks() {
        assert_eq!(
            CodeFormatter::fence("a ``` b", "md"),
            "````md\na ``` b\n````"
        );
        assert_eq!(CodeFormatter::fence("x", "rust"), "```rust\nx\n```");
    }

    #[test]
    fn labels_for_notifications() {
        assert_eq!(ContentKind::Code("rust".into()).label(), "rust code");
        assert_eq!(ContentKind::Code(String::new()).label(), "code");
        assert_eq!(ContentKind::Diagnostic.label(), "error output");
        assert_eq!(ContentKind::Prose.label(), "text");
    }
}
