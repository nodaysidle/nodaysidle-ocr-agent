use nodaysidle_ocr_agent::notify::preview;
use nodaysidle_ocr_agent::secrets::detect;

#[test]
fn framework_secret_keys_are_detected() {
    for text in [
        "SECRET_KEY = 'django-insecure-8f3k2j1h0g9f8e7d6c5b4a'",
        "secret_key_base: 9f8e7d6c5b4a39281706f5e4d3c2b1a0ffee",
        "SIGNING_KEY=9f8e7d6c5b4a39281706f5e4d3c2b1a0",
        "ENCRYPTION_KEY=9f8e7d6c5b4a39281706f5e4d3c2b1a0",
        "RAILS_MASTER_KEY=9f8e7d6c5b4a39281706f5e4d3c2b1a",
    ] {
        assert_eq!(detect(text), Some("credential assignment"), "{text}");
    }
}

#[test]
fn secrets_passed_as_command_line_flags_are_detected() {
    for text in [
        "docker login -u bob --password S3cretPass99",
        "vault login --token hvs9f8e7d6c5b4a39281706f5",
        "tool --api-key 9f8e7d6c5b4a39281706f5e4d3c2b1a0 --verbose",
    ] {
        assert_eq!(detect(text), Some("credential assignment"), "{text}");
    }
}

#[test]
fn ordinary_code_and_flags_near_the_new_key_words_stay_clean() {
    for text in [
        "let secret_key = load_key();",
        "signing_key: Option<Key>,",
        "encryption_key = derive_key(password, salt)",
        "docker login --password-stdin < token.txt",
        "pass the --password flag to log in",
        "mysql --password $DB_PASSWORD",
        "use --token <redacted> here",
        "--secret-file ./secret.txt",
    ] {
        assert_eq!(detect(text), None, "{text}");
    }
}

#[test]
fn preview_with_no_room_for_characters_does_not_panic() {
    assert_eq!(preview("abcdef", 3, 0), "…");
    assert_eq!(preview("abcdef", 3, 1), "…");
    assert_eq!(preview("abc", 3, 3), "abc");
}
