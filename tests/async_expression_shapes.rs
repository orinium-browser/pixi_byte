use pixi_byte::{JSEngine, JSValue};

/// Runs `body` inside an async function, then compares the value assigned to
/// `out`.
fn run_case(body: &str, expected: JSValue) {
    let mut engine = JSEngine::new();
    let source = format!(
        r#"
        let out;
        async function f() {{
            {body}
        }}
        f().then(value => {{ out = value; }});
        "#
    );
    engine.eval(&source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("out").unwrap(), expected, "body: {body}");
}

#[test]
fn for_of_try_return_await() {
    // A `return` inside a `try` in a for-of body must settle the enclosing
    // function with the awaited value, not run the next iteration.
    run_case(
        "for (const e of [1, 2, 3]) try { return (await Promise.resolve(e)) + 10; } catch { return -1; } return 0;",
        JSValue::from_number(11.0),
    );
}

#[test]
fn for_of_try_return_second_iteration() {
    run_case(
        "let seen = ''; for (const e of ['a', 'b']) try { seen += e; if (e === 'b') return await Promise.resolve(seen); } catch { return 'err'; } return 'no';",
        JSValue::from_string("ab".to_string()),
    );
}

#[test]
fn if_else_if_chain_await() {
    run_case(
        "let x = 2; if (x === 1) { return await Promise.resolve('one'); } else if (x === 2) { return await Promise.resolve('two'); } else { return 'other'; }",
        JSValue::from_string("two".to_string()),
    );
}

#[test]
fn await_in_template_in_operand() {
    run_case(
        "let r = await Promise.resolve(`${await Promise.resolve(3)}`); return r;",
        JSValue::from_string("3".to_string()),
    );
}

#[test]
fn concise_async_arrow_await() {
    run_case(
        "let vals = await Promise.all([1, 2].map(async e => (await Promise.resolve(e)) * 10)); return vals[0] + vals[1];",
        JSValue::from_number(30.0),
    );
}

#[test]
fn async_method_await() {
    run_case(
        "class K { async m() { let t = await Promise.resolve(4); return t + 1; } } return await new K().m();",
        JSValue::from_number(5.0),
    );
}

#[test]
fn async_private_method_await() {
    run_case(
        "class K { async #m() { return await Promise.resolve(6); } async run() { return await this.#m(); } } return await new K().run();",
        JSValue::from_number(6.0),
    );
}

#[test]
fn return_call_argument_await() {
    run_case(
        "function id(x) { return x; } _(); function _() {} return id(await Promise.resolve(9));",
        JSValue::from_number(9.0),
    );
}

#[test]
fn destructuring_array() {
    run_case(
        "let [a] = await Promise.resolve([7]); return a;",
        JSValue::from_number(7.0),
    );
}

#[test]
fn destructuring_object() {
    run_case(
        "let { a } = await Promise.resolve({ a: 3 }); return a;",
        JSValue::from_number(3.0),
    );
}

#[test]
fn promise_all_destructuring() {
    run_case(
        "let [a, b] = await Promise.all([Promise.resolve(1), Promise.resolve(2)]); return a + b;",
        JSValue::from_number(3.0),
    );
}

#[test]
fn for_of_await() {
    run_case(
        "let s = 0; for (const x of [1, 2, 3]) { s += await Promise.resolve(x); } return s;",
        JSValue::from_number(6.0),
    );
}

#[test]
fn return_await() {
    run_case(
        "return await Promise.resolve(5);",
        JSValue::from_number(5.0),
    );
}

#[test]
fn throw_await() {
    run_case(
        "try { throw await Promise.resolve(9); } catch (e) { return e; }",
        JSValue::from_number(9.0),
    );
}

#[test]
fn ternary_await() {
    run_case(
        "let x = true ? await Promise.resolve('a') : await Promise.resolve('b'); return x;",
        JSValue::from_string("a".into()),
    );
}

#[test]
fn logical_and_or_nullish() {
    run_case(
        "let a = 0 && await Promise.resolve(4); let b = 1 || await Promise.resolve(5); let c = null ?? await Promise.resolve(6); return a + b + c;",
        JSValue::from_number(7.0),
    );
}

#[test]
fn call_arguments() {
    run_case(
        "const g = (a, b) => a + b; return g(await Promise.resolve(1), await Promise.resolve(2));",
        JSValue::from_number(3.0),
    );
}

#[test]
fn template_literal() {
    run_case(
        "return `v=${await Promise.resolve(8)}`;",
        JSValue::from_string("v=8".into()),
    );
}

#[test]
fn array_literal() {
    run_case(
        "let xs = [await Promise.resolve(1), await Promise.resolve(2)]; return xs[0] + xs[1];",
        JSValue::from_number(3.0),
    );
}

#[test]
fn object_literal() {
    run_case(
        "let o = { k: await Promise.resolve(6) }; return o.k;",
        JSValue::from_number(6.0),
    );
}

#[test]
fn bare_await() {
    run_case(
        "let n = 0; await Promise.resolve().then(() => { n = 4; }); return n;",
        JSValue::from_number(4.0),
    );
}

#[test]
fn await_in_nested_async_method_stays_nested() {
    // `await` inside an object-literal method belongs to that method. Lifting
    // it into the outer function would await the parent thunk's arguments.
    run_case(
        "let o = { async m() { return (await Promise.resolve(5)) + 1; } }; return await o.m();",
        JSValue::from_number(6.0),
    );
}

#[test]
fn array_literal_await() {
    run_case(
        "return [await Promise.resolve(1), 2, await Promise.resolve(3)].join(',');",
        JSValue::from_string("1,2,3".into()),
    );
}

#[test]
fn object_literal_await() {
    run_case(
        "let o = { k: await Promise.resolve(5), j: 2 }; return o.k + o.j;",
        JSValue::from_number(7.0),
    );
}

#[test]
fn call_args_await() {
    run_case(
        "function g(a, b) { return a + b; } return g(await Promise.resolve(4), 6);",
        JSValue::from_number(10.0),
    );
}

#[test]
fn nested_expr_await() {
    run_case(
        "return [await Promise.resolve(1), { n: await Promise.resolve(2) }][1].n;",
        JSValue::from_number(2.0),
    );
}

#[test]
fn logical_and_await() {
    run_case(
        "let c = 1; return c && await Promise.resolve(7);",
        JSValue::from_number(7.0),
    );
}

#[test]
fn lr_shape_return() {
    run_case(
        "function er(o) { return o.branch[0] + o.branch[1].node; } function En() { return Promise.resolve(2); } function tr() { return Promise.resolve(1); } return er({ url: 'u', branch: [await tr(), { node: await En() }] });",
        JSValue::from_number(3.0),
    );
}

#[test]
fn comma_before_return_value() {
    run_case(
        "function f() { let l = { a: 1 }; return true && (l.p = { x: 2 }), l; } return f().p.x;",
        JSValue::from_number(2.0),
    );
}

#[test]
fn async_then_callback_value() {
    run_case(
        "async function g() { return 5; } return g().then(function (v) { return v + 1; });",
        JSValue::from_number(6.0),
    );
}

#[test]
fn then_callback_value() {
    run_case(
        "return Promise.resolve(5).then(function (v) { return v + 1; });",
        JSValue::from_number(6.0),
    );
}

#[test]
fn async_object_then_property() {
    run_case(
        "async function g() { return { p: { x: 2 } }; } return g().then(function (v) { return v.p.x; });",
        JSValue::from_number(2.0),
    );
}

#[test]
fn async_comma_before_return_value() {
    run_case(
        "async function g() { let l = { a: 1 }; return (true) && (l.p = { x: 2 }), l; } return g().then(function (v) { return v.p.x; });",
        JSValue::from_number(2.0),
    );
}

#[test]
fn async_return_null_then_runs() {
    run_case(
        "if (!0) return null; try { let t = await Promise.resolve(7); return t; } catch (e) { return null; }",
        JSValue::null(),
    );
}

#[test]
fn then_on_settled_async_promise() {
    run_case(
        "let seen = 'no'; await Promise.resolve(1).then(function() { seen = 'yes'; }); return seen;",
        JSValue::from_string("yes".into()),
    );
}

#[test]
fn await_inside_if_block() {
    run_case(
        "let V = 1; if (V) { V = await Promise.resolve(7); } return V;",
        JSValue::from_number(7.0),
    );
}

#[test]
fn if_condition_await() {
    run_case(
        "let V = 0; if (await Promise.resolve(true)) { V = 1; } return V;",
        JSValue::from_number(1.0),
    );
}

#[test]
fn if_body_block_await() {
    run_case(
        "let V = 0; if (true) { V = await Promise.resolve(7); } return V;",
        JSValue::from_number(7.0),
    );
}

#[test]
fn if_body_reassign_await() {
    run_case(
        "let b; async function r() { return 5; } if (!b) { b = await Promise.resolve(9); } return b;",
        JSValue::from_number(9.0),
    );
}

#[test]
fn while_cond_await() {
    run_case(
        "let n = 0; while (await Promise.resolve(n < 3)) { n += 1; } return n;",
        JSValue::from_number(3.0),
    );
}

#[test]
fn for_update_await() {
    run_case(
        "let n = 0; for (let i = 0; i < 3; i += await Promise.resolve(1)) { n += 1; } return n;",
        JSValue::from_number(3.0),
    );
}

#[test]
fn single_await_in_if() {
    run_case(
        "let V = 0; if (true) { V = await Promise.resolve(4); } else { V = 0; } return V;",
        JSValue::from_number(4.0),
    );
}

#[test]
fn logical_and_await_short_circuits() {
    // `a && await f()`: when `a` is falsy the operand must not be evaluated
    // at all (its side effects must not happen), matching JS semantics.
    run_case(
        "let calls = 0; async function probe() { calls += 1; return 99; } let r = false && await probe(); return (r === false ? 1 : 0) + calls * 10;",
        JSValue::from_number(1.0),
    );
}

#[test]
fn logical_and_await_taken() {
    run_case(
        "let calls = 0; async function probe() { calls += 1; return 99; } let r = true && await probe(); return r + calls;",
        JSValue::from_number(100.0),
    );
}

#[test]
fn logical_or_await_short_circuits() {
    run_case(
        "let calls = 0; async function probe() { calls += 1; return 99; } let r = 'x' || await probe(); return (r === 'x' ? 1 : 0) + calls * 10;",
        JSValue::from_number(1.0),
    );
}

#[test]
fn no_double_lowering() {
    let mut engine = JSEngine::new();
    let source = "async function f() { let x = await Promise.resolve(1); return x; } f().then(v => { out = v; }); let out;";
    let once = pixi_byte::lower_async_for_test(source);
    let twice = pixi_byte::lower_async_for_test(&once);
    assert_eq!(
        twice, once,
        "a second lowering pass must not change the text"
    );
    engine.eval(&once).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("out").unwrap(), JSValue::from_number(1.0));
}

#[test]
fn await_assignment_in_try_with_break_in_catch() {
    run_case(
        "let V; try { V = await Promise.resolve(5); } catch (t) { for (let i = 0; i < 2; i += 1) { if (i === 0) continue; break; } V = 'caught'; } return V;",
        JSValue::from_number(5.0),
    );
}

#[test]
fn loop_body_unbraced_if_try_await() {
    run_case(
        "let u = [1, 2, 3], v = []; for (let e = 0; e < u.length; e += 1) if (u[e]) try { v.push(await Promise.resolve(e * 2)); } catch (t) { return 'err'; } else v.push(0); return v.join(',');",
        JSValue::from_string("0,2,4".into()),
    );
}

#[test]
fn unbraced_loop_body_single_statement() {
    run_case(
        "let n = 0; for (let i = 0; i < 3; i += 1) n += await Promise.resolve(1); return n;",
        JSValue::from_number(3.0),
    );
}

#[test]
fn loop_body_try_with_else_branch() {
    // The try is the body of an `if`, with an `else` clause after it. Moving
    // the try into a promise chain would break the `if`/`else` pair and drop
    // the awaited statement.
    run_case(
        "let u = [1, 2, 3], v = []; for (let e = 0; e < u.length; e += 1) if (u[e]) try { v.push(await Promise.resolve(e)); } catch (t) {} else v.push(void 0); return v.join(',');",
        JSValue::from_string("0,1,2".into()),
    );
}

#[test]
fn loop_body_try_catch_with_continue() {
    // The catch clause is the whole loop body, so moving it into a Promise
    // callback would put `continue` outside the loop.
    run_case(
        "let s = 0; for (const x of [1, 2, 3]) try { if (x === 2) throw new Error('skip'); s += x; } catch { continue; } return s;",
        JSValue::from_number(4.0),
    );
}

#[test]
fn try_catch_receives_thrown_await() {
    run_case(
        "try { throw await Promise.resolve(9); } catch (e) { return e; }",
        JSValue::from_number(9.0),
    );
}

#[test]
fn try_finally_always_runs() {
    run_case(
        "let n = 0; try { const x = await Promise.resolve(1); n = x; } finally { n += 10; } return n;",
        JSValue::from_number(11.0),
    );
}

#[test]
fn try_block_return_with_await_in_object() {
    run_case(
        "try { return ({ node: await Promise.resolve(3) }).node; } catch (e) { return e; }",
        JSValue::from_number(3.0),
    );
}

#[test]
fn try_block_throw_then_finally_runs() {
    run_case(
        "let ran = 0; try { const x = await Promise.resolve(1); if (x) throw new Error('a'); } finally { ran = 1; } ",
        JSValue::undefined(),
    );
    // finally side effect is checked with a second function because the throw
    // propagates out of the helper.
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
            let ran = 0;
            async function g() {
                try { const x = await Promise.resolve(1); if (x) throw new Error('a'); }
                finally { ran = 1; }
            }
            g().catch(() => {});
            "#,
        )
        .unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("ran").unwrap(), JSValue::from_number(1.0));
}

#[test]
fn catch_clause_with_await_returns_value() {
    run_case(
        "try { await Promise.reject(new Error('boom')); } catch (e) { return await Promise.resolve(e.message); }",
        JSValue::from_string("boom".into()),
    );
}

#[test]
fn sequence_expression_awaits_and_calls() {
    run_case(
        "let seen = ''; await Promise.resolve(1), await Promise.resolve(2), function(){x()}(), function(){y()}(); function x() { seen += 'x'; } function y() { seen += 'y'; } return seen;",
        JSValue::from_string("xy".to_string()),
    );
}

#[test]
fn for_of_destructuring_try_return_await() {
    // Mirrors the SvelteKit `lr` shape: destructured loop variable,
    // unbraced try body returning an awaited concat, catch continuing.
    run_case(
        "let items = [{error: async () => 'E', idx: 1}, {error: async () => 'F', idx: 2}]; let acc = []; for (let {error: r, idx: i} of items) try { return acc.concat(i + ':' + (await r())).join(''); } catch { continue; } return 'none';",
        JSValue::from_string("1:E".to_string()),
    );
}

#[test]
fn for_of_try_return_catch_continue() {
    run_case(
        "let seen = ''; for (const e of ['a', 'b', 'c']) try { if (e === 'b') throw new Error('x'); seen += e; if (e === 'c') return await Promise.resolve(seen); } catch { continue; } return 'no';",
        JSValue::from_string("ac".to_string()),
    );
}

#[test]
fn if_branch_return_after_await_binding() {
    run_case(
        "if (true) { let s = await Promise.resolve(3); return s; } return 9;",
        JSValue::from_number(3.0),
    );
}

#[test]
fn if_branch_return_after_loop_break() {
    run_case(
        "if (true) { let s = 0; for (let i = 0; i < 3; i++) { s += await Promise.resolve(i); if (i === 1) break; } return s; } return 9;",
        JSValue::from_number(1.0),
    );
}

#[test]
fn if_continuation_does_not_shadow_outer_v() {
    // The generated `.then` continuation parameter must not shadow outer
    // variables (`v`) that rest code after the `if` still reads.
    run_case(
        "let v = 41; if (await Promise.resolve(true)) { v += 1; } v += 1; return v;",
        JSValue::from_number(43.0),
    );
}

#[test]
fn if_else_if_branch_without_match_falls_through() {
    // An `else if` whose condition is false must let execution continue
    // after the whole chain (not return the lowered chain's value).
    run_case(
        "let x = 2; if (x === 1) { return 1; } else if (x >= 400 && await Promise.resolve(true)) { return 2; } return 9;",
        JSValue::from_number(9.0),
    );
}

#[test]
fn unbraced_for_of_try_return_await() {
    // Unbraced loop body: the try-return rewrite must stop at the try
    // block's closing brace, not at the next `;` inside the catch.
    run_case(
        "for (const x of [1, 2, 3]) try { return await Promise.resolve(x * 10); } catch { continue; } return -1;",
        JSValue::from_number(10.0),
    );
}

#[test]
fn unbraced_for_of_try_return_second_iteration() {
    run_case(
        "let seen = ''; for (const x of ['a', 'b']) try { seen += x; if (x === 'b') return await Promise.resolve(seen); } catch { continue; } return 'no';",
        JSValue::from_string("ab".to_string()),
    );
}

#[test]
fn for_of_try_return_over_generator() {
    // The step-machine lowering consumes the iterable by index; a
    // generator (no `.length`, no indexed access) must be materialized
    // first, or the first iteration destructures `undefined`.
    run_case(
        "function* gen() { yield { v: 1, r: async () => 5 }; yield { v: 2, r: async () => 9 }; } let out = []; for (let {v, r} of gen()) try { let c = out.concat({node: await r(), v}); return c[0].node + c[0].v; } catch { continue; } return -1;",
        JSValue::from_number(6.0),
    );
}

#[test]
fn multi_declarator_awaited_destructuring() {
    // `let a = S(), o = x(), { crate } = await a;` (node2 `y`): declarators
    // before the awaited one must run before the operand is evaluated. The
    // operand reads `a`, which is only bound by an earlier declarator in the
    // same statement. Hoisting the await to a binding before the statement
    // would read `a` uninitialized and destructure `undefined`.
    run_case(
        "function S() { return Promise.resolve({ crate: { id: 'ui_layout' } }); } function x() { return 1; } let a = S(), o = x(), { crate: s } = await a; return s.id;",
        JSValue::from_string("ui_layout".to_string()),
    );
}

#[test]
fn multi_declarator_awaited_destructuring_operand_calls() {
    run_case(
        "function S(v) { return Promise.resolve({ crate: { id: v } }); } let r = 'ui_layout', a = S(r), { crate: s } = await a; return s.id;",
        JSValue::from_string("ui_layout".to_string()),
    );
}

#[test]
fn single_declarator_awaited_destructuring_still_works() {
    run_case(
        "let { crate: s } = await Promise.resolve({ crate: { id: 'x' } }); return s.id;",
        JSValue::from_string("x".to_string()),
    );
}

#[test]
fn guard_instanceof_and_await_skipped_on_string() {
    // Mirrors the SvelteKit fetch wrapper: `t instanceof Request && (r = { body: await t.blob(), ... })`
    // with a string input must not evaluate the await at all. pixi_byte has no
    // `Request` global, so the guard is exercised with a local stand-in class.
    run_case(
        "class Request {} let r; let t = 'https://example.com/x.html'; t instanceof Request && (r = { body: await t.blob() }); return r === undefined ? 'skipped' : 'ran';",
        JSValue::from_string("skipped".into()),
    );
}

#[test]
fn guard_instanceof_and_await_runs_on_request_like() {
    run_case(
        "class Req { blob() { return Promise.resolve('BLOB'); } } let r; let t = new Req(); t instanceof Req && (r = { body: await t.blob() }); return r && r.body;",
        JSValue::from_string("BLOB".into()),
    );
}
