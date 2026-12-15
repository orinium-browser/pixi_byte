use pixi_byte::JSEngine;

#[test]
fn async_methods_accept_keyword_names_and_wait_for_promises() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
        const ready = Promise.withResolvers();
        let seen = [];
        const api = { async delete(x) { const v = await ready.promise; return x + v; },
            async default() {return "d"}, async() {return 3} };
        api.delete("a").then(s => seen.push(s));
        api.default().then(s => seen.push(s));
        seen.push(api.async());
    "#,
        )
        .unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("seen.join(',')").unwrap().to_string(), "3,d");
    engine.eval("ready.resolve('b')").unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("seen.join(',')").unwrap().to_string(), "3,d,ab");
}
