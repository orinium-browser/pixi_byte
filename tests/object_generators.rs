use pixi_byte::JSEngine;

#[test]
fn generator_methods_support_named_and_computed_keys() {
    let mut engine = JSEngine::new();
    let value = engine
        .eval(
            r#"
        const api = { *empty() {}, *values(n) { yield n; }, *["items"]() { yield 3; } };
        [api.empty().next().done, api.values(7).next().value, api.items().next().value].join(",");
    "#,
        )
        .unwrap();
    assert_eq!(value.to_string(), "true,7,3");
}
