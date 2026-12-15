use pixi_byte::JSEngine;

#[test]
fn nested_await_with_an_object_default_stays_in_the_invoked_function() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
        const seen = [];
        const data = "outer";
        async function read(data) { seen.push(data); return data; }
        async function load() {
            const response = await async function(data, options = {}) {
                const result = await read(data);
                return result;
            }("inner");
            seen.push(response);
        }
        load();
    "#,
        )
        .unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(
        engine.eval("seen.join(',')").unwrap().to_string(),
        "inner,inner"
    );
}

#[test]
fn untaken_else_if_does_not_invoke_an_async_callback() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
        const seen = [];
        async function navigate(mode) {
            if (mode === "error") seen.push("error");
            else if (mode === "submit") {
                let data = await async function(request, config={}) {
                    return await Promise.resolve(request.method.toUpperCase());
                }({method:"post"});
                seen.push(data);
            }
            seen.push("end");
        }
        navigate("read").then(() => navigate("submit"));
    "#,
        )
        .unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(
        engine.eval("seen.join(',')").unwrap().to_string(),
        "end,POST,end"
    );
}
