use pixi_byte::JSEngine;

#[test]
fn object_to_string_honors_an_inherited_string_tag_and_calls_its_getter_once() {
    let mut engine = JSEngine::new();
    let val = engine
        .eval(
            r#"
        let calls = 0;
        const proto = {};
        Object.defineProperty(proto, Symbol.toStringTag, {
            get() { calls++; return this.tag; }
        });
        const value = Object.create(proto);
        value.tag = "Collection";
        const a = Object.prototype.toString.call(value);
        value.tag = 3;
        const b = Object.prototype.toString.call(value);
        [a, b, calls, Object.prototype.toString.call([])].join("|");
    "#,
        )
        .unwrap();
    assert_eq!(
        val.to_string(),
        "[object Collection]|[object Object]|2|[object Array]"
    );
}
