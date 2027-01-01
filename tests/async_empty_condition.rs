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

#[test]
fn break_before_nested_unbraced_loop_keeps_both_breaks_valid() {
    let src = r#"
        async function collect() {
            let out = [];
            for (let i = 0; i < 5; i++) {
                out.push(await Promise.resolve(i));
                if (i === 3) break;
                for (let j = 0; j < 3; j++)
                    if (j === 0) out.push('a');
                    else { out.push('b'); break; }
            }
            return out.join(',');
        }
        var value;
        collect().then(v => { value = v; });
    "#;
    assert_ne!(lower_async_for_test(src), src);
    let mut engine = JSEngine::new();
    engine.eval(src).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(
        engine.eval("value").unwrap().to_string(),
        "0,a,b,1,a,b,2,a,b,3"
    );
}
