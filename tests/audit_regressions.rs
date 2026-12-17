use nodaysidle_ocr_agent::formatter::{CodeFormatter, ContentKind};
use nodaysidle_ocr_agent::secrets::detect;

#[test]
fn languages_with_shared_syntax_are_told_apart() {
    for (want, text) in [
        ("rust", "fn f(x: Option<u8>) -> u8 {\n    match x {\n        Some(v) => v,\n        None => 0,\n    }\n}"),
        ("rust", "match x {\n    Some(v) => v,\n    None => 0,\n}"),
        ("rust", "const MAX: usize = 10;\npub fn a() -> usize { MAX }"),
        ("typescript", "const f = x => x + 1"),
        ("typescript", "items.map(x => x + 1)\n  .filter(y => y > 2)"),
        ("typescript", "app.get('/', (req, res) => {\n  res.send('ok');\n});"),
        ("typescript", "import React from 'react'\nimport App from './App'"),
        ("typescript", "type Id = string"),
        ("typescript", "rules: {\n  module: $ => repeat($._statement),\n}"),
        ("typescript", "  query: string,\n): Promise<Track[]> => {"),
        ("python", "def f(x): return x"),
        ("python", "def f(\n    path: str,\n    n: int,\n) \u{2014} dict:\n    return {}"),
        ("python", "class A(B):  # note\n    pass"),
        // As OCR returns it: the arrow is read as a dash.
        ("python", "def f(path: str) \u{2014} dict:\n    return {}"),
        ("python", "def f():  # note\n    return 1"),
        ("python", "import os\nimport sys"),
        ("python", "class A(B):\n    pass"),
    ] {
        assert_eq!(CodeFormatter::detect_kind(text), ContentKind::Code(want.into()), "{text}");
    }
}

#[test]
fn prose_is_not_fenced() {
    for text in [
        "The government will raise\nimport taxes on steel next year.",
        "You can also\ntype a name (optional) and press OK.",
        "Join the evening\nclass (room 4): bring a pen.",
        "Press File => Open (Ctrl+O) to load.",
    ] {
        assert_eq!(
            CodeFormatter::detect_kind(text),
            ContentKind::Prose,
            "{text}"
        );
    }
}

#[test]
fn passwords_and_url_credentials_are_secrets() {
    for text in [
        "password: Tr0ub4dor&3xyz",
        "password = hunter2",
        "DB_PASSWORD=correct-horse-battery-staple",
        "postgres: //admin:S3cretPass99@db.internal:5432/app",
        "Authorization: Bearer 9f8e7d6c5b4a39281706f5e4d3c2b1a0",
        "password: \u{201c}abcdefgh12345678\u{201d}",
        "\u{2014}BEGIN OPENSSH PRIVATE KEY\u{2014}",
    ] {
        assert!(detect(text).is_some(), "{text}");
    }
    for text in [
        "password: required",
        "password: string",
        "Password: must be 8+ characters",
        "password = get_password()",
        "Forgot password: click here",
        "see https://github.com/a/b@v1:2",
    ] {
        assert_eq!(detect(text), None, "{text}");
    }
}
