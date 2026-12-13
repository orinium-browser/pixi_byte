//! A RegExp literal may start a branch body right after `if (...)` /
//! `while (...)` condition `)`. The lexer must not read that `/` as division.

use pixi_byte::{JSEngine, JSValue};

fn eval_bool(source: &str) -> bool {
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap() == JSValue::from_bool(true)
}

#[test]
fn regexp_literal_as_if_branch_without_braces() {
    assert!(eval_bool(
        r#"
        let r = '';
        if (1 < 2) /A/.test('A') && (r = 'ok');
        r === 'ok';
        "#
    ));
}

#[test]
fn regexp_literal_as_if_branch_is_not_division_result() {
    assert!(eval_bool(
        r#"
        let r = '';
        if (1 > 2) /A/.test('A') && (r = 'bad');
        r === '';
        "#
    ));
}

#[test]
fn regexp_literal_after_while_condition() {
    assert!(eval_bool(
        r#"
        let r = 0;
        while (/A/.test('A') && false) r++;
        if (true) /A/.test('A') && (r = 7);
        r === 7;
        "#
    ));
}
