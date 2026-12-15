use pixi_byte::{JSEngine, lower_async_for_test, module_dependencies};

#[test]
fn for_ever_keeps_unrelated_async_functions_promise_returning() {
    let src = r#"
        async function read() {
            for (;;) {
                const item = await Promise.resolve({ done: true });
                if (item.done) return 5;
            }
        }
        async function other() { return; }
        var output = "";
        other().finally(() => { output += "done"; });
        read().then(value => { output += value; });
    "#;
    let lowered = lower_async_for_test(src);
    assert_ne!(lowered, src);
    module_dependencies(&lowered).unwrap();
    let mut engine = JSEngine::new();
    engine.eval(src).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("output").unwrap().to_string(), "done5");
}

#[test]
fn async_loop_with_only_a_comment_as_condition_can_break() {
    let src = r#"
        async function sum() {
            let n = 0;
            for (let i = 1; /* until done */ ; ++i) {
                n += await Promise.resolve(i);
                if (i === 2) break;
            }
            return n;
        }
        var value;
        sum().then(n => { value = n; });
    "#;
    assert_ne!(lower_async_for_test(src), src);
    let mut engine = JSEngine::new();
    engine.eval(src).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("value").unwrap().to_string(), "3");
}
