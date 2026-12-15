use pixi_byte::{TokenKind, module_dependencies};

#[test]
fn unexpected_punctuation_is_printable_in_a_diagnostic() {
    assert_eq!(TokenKind::LeftBrace.to_string(), "LeftBrace");
    assert!(module_dependencies("class Broken { + }").is_err());
}

#[test]
fn diagnostic_truncation_preserves_utf8() {
    let text = format!("{}{}", "a".repeat(119), "あいう");
    let _ = TokenKind::String(text).to_string();
}
