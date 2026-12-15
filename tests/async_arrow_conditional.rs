use pixi_byte::{JSEngine, lower_async_for_test};

#[test]
fn concise_async_arrow_stops_at_the_outer_conditional_colon() {
    let source = r#"
        let seen = [];
        function make(flag, item) {
            return { load: flag ? async () => item ? item : 0 : () => 42 };
        }
        make(true, 7).load().then(v => seen.push(v));
        make(true, 0).load().then(v => seen.push(v));
        seen.push(make(false, 1).load());
    "#;
    assert_ne!(lower_async_for_test(source), source);
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("seen.join(',')").unwrap().to_string(), "42,7,0");
}
