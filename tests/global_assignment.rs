//! Assignment to an undeclared name creates a global property in sloppy mode
//! and throws a `ReferenceError` in strict mode.

use pixi_byte::error::JSError;
use pixi_byte::{JSEngine, JSValue};

/// Reads a global property. Top-level `this` is the global object, which the
/// browser layer also exposes as `globalThis`.
fn global(engine: &mut JSEngine, name: &str) -> JSValue {
    engine.eval(&format!("this.{name}")).unwrap()
}

#[test]
fn block_assignment_creates_global_property() {
    let mut engine = JSEngine::new();
    engine.eval("{ let inner = 0; __a = 1; }").unwrap();
    assert_eq!(global(&mut engine, "__a").to_number(), 1.0);
}

#[test]
fn top_level_assignment_creates_global_property() {
    let mut engine = JSEngine::new();
    engine.eval("x = 1;").unwrap();
    assert_eq!(global(&mut engine, "x").to_number(), 1.0);
}

#[test]
fn sloppy_function_assignment_creates_global_property() {
    let mut engine = JSEngine::new();
    engine.eval("function f() { __b = 2; } f();").unwrap();
    assert_eq!(global(&mut engine, "__b").to_number(), 2.0);
}

#[test]
fn strict_function_assignment_throws_reference_error() {
    let mut engine = JSEngine::new();
    let error = engine
        .eval("(function () { \"use strict\"; __c = 1; })()")
        .unwrap_err();
    assert!(
        matches!(error, JSError::ReferenceError(_)),
        "expected ReferenceError, got {error:?}"
    );
    assert!(global(&mut engine, "__c").strict_equals(&JSValue::undefined()));
}

#[test]
fn strict_assignment_updates_declared_global_binding() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                "use strict";
                var __d = 1;
                __d = 2;
                __d;
            "#,
        )
        .unwrap();
    assert_eq!(result.to_number(), 2.0);
}
