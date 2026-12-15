use pixi_byte::{JSEngine, lower_async_for_test};

#[test]
fn conditional_return_keeps_immediately_invoked_functions_in_their_branches() {
    let source = r#"
        let seen = [];
        async function choose(local, n) {
            return local ? function(x){seen.push("local");return x}(n)
                : await async function(x){seen.push("remote");return await Promise.resolve(x+1)}(n);
        }
        choose(true, 1).then(v => { seen.push(v); return choose(false, 2); })
            .then(v => seen.push(v));
    "#;
    assert_ne!(lower_async_for_test(source), source);
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(
        engine.eval("seen.join(',')").unwrap().to_string(),
        "local,1,remote,3"
    );
}

#[test]
fn conditional_return_leaves_the_other_promise_unstarted() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
        let seen = [];
        function load() {seen.push("load"); return Promise.resolve("remote")}
        async function choose(flag) { return flag ? "local" : await load() }
        choose(true).then(v => seen.push(v));
    "#,
        )
        .unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("seen.join(',')").unwrap().to_string(), "local");
}
