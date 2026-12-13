//! String.prototype.split(RegExp) must include capture groups, per ECMAScript.

use pixi_byte::{JSEngine, JSValue};

fn eval_bool(source: &str) -> bool {
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap() == JSValue::from_bool(true)
}

#[test]
fn split_regexp_includes_captures_between_brackets() {
    assert!(eval_bool(
        r#"
        const result = '[crate_id]'.split(/\[(.+?)\](?!\])/);
        result.length === 3 && result[0] === '' && result[1] === 'crate_id' && result[2] === '';
        "#
    ));
}

#[test]
fn split_regexp_includes_captures_digits() {
    assert!(eval_bool(
        r#"
        const result = 'a1b2c'.split(/(\d)/);
        result.length === 5 && result[0] === 'a' && result[1] === '1' && result[2] === 'b' && result[3] === '2' && result[4] === 'c';
        "#
    ));
}

#[test]
fn split_global_regexp_includes_captures() {
    assert!(eval_bool(
        r#"
        const result = 'a1b2'.split(/(\d)/g);
        result.length === 5 && result[0] === 'a' && result[1] === '1' && result[2] === 'b' && result[3] === '2' && result[4] === '';
        "#
    ));
}

#[test]
fn split_regexp_two_captures_per_match() {
    assert!(eval_bool(
        r#"
        const result = 'a1:2b'.split(/(\d):(\d)/);
        result.length === 4 && result[0] === 'a' && result[1] === '1' && result[2] === '2' && result[3] === 'b';
        "#
    ));
}

#[test]
fn split_regexp_without_captures() {
    assert!(eval_bool(
        r#"
        const result = 'a1b2'.split(/\d/);
        result.length === 3 && result[0] === 'a' && result[1] === 'b' && result[2] === '';
        "#
    ));
}

#[test]
fn split_regexp_no_match() {
    assert!(eval_bool(
        r#"
        const result = 'abc'.split(/x/);
        result.length === 1 && result[0] === 'abc';
        "#
    ));
}

#[test]
fn split_regexp_match_at_end() {
    assert!(eval_bool(
        r#"
        const result = 'ab'.split(/b/);
        result.length === 2 && result[0] === 'a' && result[1] === '';
        "#
    ));
}

#[test]
fn split_regexp_match_at_start() {
    assert!(eval_bool(
        r#"
        const result = 'ba'.split(/b/);
        result.length === 2 && result[0] === '' && result[1] === 'a';
        "#
    ));
}

#[test]
fn split_regexp_empty_match_does_not_loop() {
    assert!(eval_bool(
        r#"
        const result = 'ab'.split(/x*/);
        result.length >= 1;
        "#
    ));
}

#[test]
fn split_regexp_does_not_corrupt_last_index() {
    assert!(eval_bool(
        r#"
        const re = /(\d)/g;
        const first = 'a1b2'.split(re);
        const second = 'a1b2'.split(re);
        first.length === second.length && first[1] === '1' && second[1] === '1';
        "#
    ));
}

#[test]
fn split_regexp_undefined_capture_is_undefined() {
    assert!(eval_bool(
        r#"
        const result = 'ab'.split(/(x)|(b)/);
        result.length >= 3 && result[0] === 'a' && result[1] === undefined && result[2] === 'b';
        "#
    ));
}

#[test]
fn split_regexp_no_match_with_capture_class() {
    assert!(eval_bool(
        r#"
        const result = 'crates'.split(/([%/?#])/);
        result.length === 1 && result[0] === 'crates';
        "#
    ));
}

#[test]
fn split_regexp_no_match_capture_only() {
    assert!(eval_bool(
        r#"
        const result = 'abc'.split(/(x)/);
        result.length === 1 && result[0] === 'abc';
        "#
    ));
}

#[test]
fn split_regexp_every_char_matches() {
    assert!(eval_bool(
        r#"
        const result = 'aaa'.split(/a/);
        result.length === 4 && result.every(function(v){ return v === ''; });
        "#
    ));
}

#[test]
fn split_regexp_global_same_as_plain() {
    assert!(eval_bool(
        r#"
        const a = 'a1'.split(/(\d)/g);
        const b = 'a1'.split(/(\d)/);
        a.length === 3 && b.length === 3 && a[1] === '1' && a[2] === '';
        "#
    ));
}

#[test]
fn split_regexp_same_regexp_twice_same_result() {
    assert!(eval_bool(
        r#"
        const re = /(1)/;
        const a = 'a1b'.split(re);
        const b = 'a1b'.split(re);
        a.length === 3 && b.length === 3 && a[1] === '1' && b[1] === '1' && a[2] === 'b' && b[2] === 'b';
        "#
    ));
}

#[test]
fn split_regexp_empty_input() {
    assert!(eval_bool(
        r#"
        const result = ''.split(/a/);
        result.length === 1 && result[0] === '';
        "#
    ));
}

#[test]
fn nested_arrow_param_shadow_and_template() {
    assert!(eval_bool(
        r#"
        function t(){ return `/x`; }
        const segs = ['crates', '[crate_id]'];
        const parts = segs.map((e) => {
          return `/` + e.split(/\[(.+?)\](?!\])/).map((e, n) => { if (n % 2) return 'P'; return e; }).join(``);
        });
        parts.length === 2 && parts[0] === '/crates' && parts[1] === '/P';
        "#
    ));
}

#[test]
fn split_of_split_element_string_receiver() {
    // 要素は共有ベースの StrSlice。2回目の split でオフセットが二重加算されないこと。
    assert!(eval_bool(
        r#"
        const segs = 'crates/[crate_id]'.split('/');
        const a = segs[0].split(/X/);
        const b = segs[1].split(/X/);
        segs.length === 2 && segs[0] === 'crates' && segs[1] === '[crate_id]'
          && a.length === 1 && a[0] === 'crates'
          && b.length === 1 && b[0] === '[crate_id]';
        "#
    ));
}

#[test]
fn split_of_split_element_nested_map() {
    assert!(eval_bool(
        r#"
        function t(){ return `/x`; }
        const parts = 'crates/[crate_id]'.split('/').map((seg) => {
          return seg.split(/X/).length;
        });
        parts.length === 2 && parts[0] === 1 && parts[1] === 1;
        "#
    ));
}

#[test]
fn split_string_separator_on_split_element() {
    assert!(eval_bool(
        r#"
        const segs = 'crates/[crate_id]'.split('/');
        const a = segs[0].split('/');
        const b = segs[1].split('/');
        a.length === 1 && a[0] === 'crates' && b.length === 1 && b[0] === '[crate_id]';
        "#
    ));
}
