use pixi_byte::JSEngine;

#[test]
fn with_resolvers_creates_independent_capabilities_with_bound_functions() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
        var seen = [];
        const first = Promise.withResolvers();
        const {promise, resolve, reject} = Promise.withResolvers();
        first.promise.then(value => seen.push("ok:" + value));
        promise.catch(reason => seen.push("err:" + reason));
        const detached = first.resolve;
        detached("one");
        first.reject("ignored");
        reject("two");
        resolve("ignored");
    "#,
        )
        .unwrap();
    assert_eq!(engine.eval("seen.length").unwrap().to_string(), "0");
    engine.run_jobs().unwrap();
    assert_eq!(
        engine.eval("seen.join(',')").unwrap().to_string(),
        "ok:one,err:two"
    );
}

#[test]
fn with_resolvers_uses_its_receiver_as_constructor_and_validates_the_executor() {
    let mut engine = JSEngine::new();
    let result = engine.eval(r#"
        function Custom(executor) { executor(x => x + 1, x => x - 1); }
        Custom.make = Promise.withResolvers;
        const capability = Custom.make();
        function Invalid(executor) { executor(1, 2); }
        Invalid.make = Promise.withResolvers;
        let rejected = false;
        try { Invalid.make(); } catch (e) { rejected = e.name === "TypeError"; }
        [capability.promise instanceof Custom, capability.resolve(2), capability.reject(2), rejected].join(",");
    "#).unwrap();
    assert_eq!(result.to_string(), "true,3,1,true");
}
