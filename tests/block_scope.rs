//! `let`/`const` are block scoped.
//!
//! The compiler used to bind every `let`/`const` in the enclosing *function*
//! scope, so a block-local declaration silently overwrote a parameter or an
//! outer local with the same name. That broke real bundles: Vite's preload
//! helper declares `let a = {all, styles}` inside an `if` and then calls its
//! `a` parameter, which is a `TypeError` once the parameter was clobbered.

use pixi_byte::JSEngine;

fn eval(source: &str) -> String {
    let mut engine = JSEngine::new();
    engine
        .eval(source)
        .unwrap_or_else(|error| panic!("eval failed for {source:?}: {error}"))
        .to_console_string()
}

fn invalidates_parameter_from_inner_block() {
    assert_eq!(
        eval("(function (a) { if (true) { let a = { x: 1 }; } return typeof a; })(7)"),
        "number"
    );
    assert_eq!(
        eval("(function (a) { if (true) { let a = { x: 1 }; } return a; })(7)"),
        "7"
    );
}

fn block_let_does_not_clobber_a_callable_parameter() {
    // The shape that stopped crates.io: the inner `let a` must not replace the
    // `a` parameter the function later calls.
    assert_eq!(
        eval(
            "function outer(a, o, s) { if (o) { let a = { all: 1, styles: 2 }; } return a(1); }
             outer(function (x) { return x + 41; }, true, null);"
        ),
        "42"
    );
    // Two sibling blocks may each declare the same name.
    assert_eq!(
        eval(
            "function f(a) { { let a = 1; } { let a = 2; } return a; }
             f('param');"
        ),
        "param"
    );
}

fn block_let_is_invisible_outside_the_block() {
    assert_eq!(eval("{ let hidden = 1; } typeof hidden;"), "undefined");
    assert_eq!(eval("let x = 5; { let x = 1; x = x + 1; } x;"), "5");
    assert_eq!(
        eval("function f() { let out = 1; { let out = 2; } return out; } f();"),
        "1"
    );
}

fn block_const_is_invisible_outside_the_block() {
    assert_eq!(eval("{ const hidden = 1; } typeof hidden;"), "undefined");
    assert_eq!(
        eval("function f() { const v = 1; { const v = 2; } return v; } f();"),
        "1"
    );
}

fn return_unwinds_block_scopes() {
    assert_eq!(
        eval(
            "function f(a) { { let a = 1; if (a) { return 'inner'; } } } f('param') + f('param');"
        ),
        "innerinner"
    );
    // The caller's own binding survives repeated calls.
    assert_eq!(
        eval(
            "function g() { let v = 'g'; { let v = 'block'; return 1; } } g(); g(); let v = 'global'; v;"
        ),
        "global"
    );
}

fn break_unwinds_block_scopes() {
    assert_eq!(
        eval(
            "function f(a) {
                 let total = 0;
                 for (let i = 0; i < 5; i++) {
                     if (i === 2) { let a = 'block'; break; }
                     total = total + i;
                 }
                 return a + ':' + total;
             }
             f('param');"
        ),
        "param:1"
    );
}

fn continue_unwinds_block_scopes() {
    assert_eq!(
        eval(
            "function f(a) {
                 let total = 0;
                 for (let i = 0; i < 4; i++) {
                     { let a = i * 10; if (i % 2 === 0) { continue; } }
                     total = total + i;
                 }
                 return a + ':' + total;
             }
             f('param');"
        ),
        "param:4"
    );
}

fn throw_unwinds_block_scopes() {
    assert_eq!(
        eval(
            "function f(a) {
                 let caught = 0;
                 for (let i = 0; i < 3; i++) {
                     try {
                         { let a = { all: i }; if (i >= 0) { throw i; } }
                     } catch (error) {
                         caught = caught + error + 1;
                     }
                 }
                 return a + ':' + caught;
             }
             f('param');"
        ),
        "param:6"
    );
    // A throw that leaves the frame does not disturb the next call.
    assert_eq!(
        eval(
            "function boom(a) { { let a = 1; throw new Error('x'); } }
             function safe(a) { try { boom('inner'); } catch (e) {} return a; }
             safe('param');"
        ),
        "param"
    );
}

fn switch_cases_share_a_single_scope() {
    assert_eq!(
        eval(
            "let result = 0;
             switch (1) {
                 case 1: let shared = 40; result = shared;
                 case 2: result = shared + 2; break;
                 default: result = -1;
             }
             result;"
        ),
        "42"
    );
    assert_eq!(
        eval("switch (0) { case 0: let only = 1; } typeof only;"),
        "undefined"
    );
    // `break` inside a nested block of a case still unwinds that block.
    assert_eq!(
        eval(
            "function f(a) {
                 let v = 0;
                 switch (1) { case 1: { let a = 'block'; v = 1; break; } }
                 return a + ':' + v;
             }
             f('param');"
        ),
        "param:1"
    );
}

fn for_let_closures_capture_per_iteration() {
    assert_eq!(
        eval(
            "let fns = [];
             for (let i = 0; i < 3; i++) { fns.push(function () { return i; }); }
             fns[0]() + ':' + fns[1]() + ':' + fns[2]();"
        ),
        "0:1:2"
    );
}

fn var_in_a_block_hoists_to_the_function() {
    assert_eq!(
        eval("function f() { if (true) { var v = 3; } return v; } f();"),
        "3"
    );
    assert_eq!(
        eval("function f() { { var v = 1; } { var v = 2; } return v; } f();"),
        "2"
    );
}

fn catch_binding_stays_lexical() {
    assert_eq!(
        eval("function f(e) { try { throw 1; } catch (e) { } return e; } f(5);"),
        "5"
    );
    assert_eq!(
        eval(
            "let seen = '';
             try { throw 'x'; } catch (error) { seen = typeof error; }
             seen;"
        ),
        "string"
    );
    assert_eq!(eval("typeof error;"), "undefined");
}

fn nested_blocks_shadow_three_levels_deep() {
    assert_eq!(
        eval(
            "function f() {
                 let v = 1;
                 { let v = 2; { let v = 3; { let v = 4; } } }
                 return v;
             }
             f();"
        ),
        "1"
    );
    assert_eq!(
        eval(
            "function f() {
                 let log = '';
                 { let v = 2; log = log + v; { let v = 3; log = log + v; { let v = 4; log = log + v; } } }
                 return log;
             }
             f();"
        ),
        "234"
    );
}

fn declaration_list_inside_a_block_is_block_scoped() {
    // Minified bundles write `let a, l = ...` — one statement that declares
    // several names. Both belong to the block, not to the function.
    assert_eq!(
        eval("function f(a) { if (true) { let a, l = document; } return typeof a; } f(7);"),
        "number"
    );
    assert_eq!(
        eval("function f(a) { { let a, b = 2; a = b; } return a; } f('param');"),
        "param"
    );
    assert_eq!(
        eval("function f(a) { if (true) { let a, l = 1; } return a; } f(7);"),
        "7"
    );
    // A declaration list at the top of a block is still visible in that block.
    assert_eq!(
        eval(
            "function f() { let out = 0; { let a, b; a = 20; b = 22; out = a + b; } return out; } f();"
        ),
        "42"
    );
}

fn block_scoped_function_declarations_still_call() {
    // A block that declares a function and a `let` must still run its body in
    // the right environment.
    assert_eq!(
        eval(
            "function f() {
                 let out = 0;
                 { let step = 2; function add(n) { return n + step; } out = add(40); }
                 return out;
             }
             f();"
        ),
        "42"
    );
}

#[test]
fn suite_block_scope_basics() {
    invalidates_parameter_from_inner_block();
    block_let_does_not_clobber_a_callable_parameter();
    block_let_is_invisible_outside_the_block();
    block_const_is_invisible_outside_the_block();
}

#[test]
fn suite_block_scope_unwinds() {
    return_unwinds_block_scopes();
    break_unwinds_block_scopes();
    continue_unwinds_block_scopes();
    throw_unwinds_block_scopes();
}

#[test]
fn suite_block_scope_interactions() {
    switch_cases_share_a_single_scope();
    for_let_closures_capture_per_iteration();
    var_in_a_block_hoists_to_the_function();
    catch_binding_stays_lexical();
    nested_blocks_shadow_three_levels_deep();
    declaration_list_inside_a_block_is_block_scoped();
    block_scoped_function_declarations_still_call();
}
