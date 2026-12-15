use pixi_byte::{JSEngine, lower_async_for_test};

#[test]
fn separate_the_last_await_from_the_generated_loop_update() {
    let source = r#"
        async function retry() {
            let n = 0;
            for (let i = 0; i < 2; i++) {
                await Promise.resolve(), n = await Promise.resolve(n + 1)
            }
            return n;
        }
        var output;
        retry().then(value => { output = value; });
    "#;
    assert_ne!(lower_async_for_test(source), source);
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("output").unwrap().to_string(), "2");
}
