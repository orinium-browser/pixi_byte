use pixi_byte::{JSEngine, lower_async_for_test};

#[test]
fn bare_return_before_closing_brace_does_not_consume_the_following_await() {
    let source = r#"
        var calls = 0;
        async function run(skip) {
            if (skip != null) {
                if (skip) { calls++; return }
                if (await Promise.resolve(false)) return;
            }
            calls += 10;
        }
        run(true).then(() => { calls += 100; });
    "#;
    assert_ne!(lower_async_for_test(source), source);
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("calls").unwrap().to_string(), "101");
}
