use pixi_byte::{JSEngine, lower_async_for_test};

#[test]
fn nested_and_outer_handlers_settle_independently() {
    let source = r#"
        let seen = [];
        const deferred = Promise.withResolvers();
        async function run(fail) {
            const next = async () => {
                try { return await deferred.promise; }
                catch (err) { return "inner-" + err; }
            };
            try {
                const value = await next();
                if (fail) throw "bad";
                return value;
            } catch (err) { return "outer-" + err; }
        }
        run(false).then(v => seen.push(v));
        run(true).then(v => seen.push(v));
    "#;
    assert_ne!(lower_async_for_test(source), source);
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("seen.length").unwrap().to_string(), "0");
    engine.eval("deferred.reject('missing')").unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(
        engine.eval("seen.sort().join(',')").unwrap().to_string(),
        "inner-missing,outer-bad"
    );
}

#[test]
fn nested_try_does_not_disable_await_in_a_sibling_private_method() {
    let source = r#"
        async function process() {
            let run = async () => { try { return await task(); } catch (e) { return null; } };
            try { return await run(); } catch (e) { return "failed"; }
        }
        const pending = Promise.withResolvers();
        let seen = [];
        class View {
            start() { return this.#load(); }
            async #load() {
                let data = await async function() { return pending.promise }(),
                    value = data.read();
                return value;
            }
        }
        new View().start().then(value => seen.push(value));
    "#;
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("seen.length").unwrap().to_string(), "0");
    engine
        .eval("pending.resolve({ read() {return 42} })")
        .unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("seen.join(',')").unwrap().to_string(), "42");
}
