use pixi_byte::{JSEngine, lower_async_for_test, statement_spans_for_test};

#[test]
fn invocation_belongs_to_the_expression_after_a_function_body() {
    let src = "await async function(a){return a}(1),await async function(){return 2}();done()";
    let spans = statement_spans_for_test(src);
    assert_eq!(spans.len(), 2);
    assert_eq!(&src[spans[1].0..spans[1].1], "done()");
    assert_eq!(statement_spans_for_test("function f(){}(g)()").len(), 2);
}

#[test]
fn immediately_invoked_async_functions_complete_in_sequence() {
    let source = r#"
        let seen = [];
        async function run(n) {
            await async function(){seen.push(await Promise.resolve("start"))}(),
            await async function(x){seen.push(x)}(n);
            seen.push("done");
        }
        run("next");
    "#;
    assert_ne!(lower_async_for_test(source), source);
    let mut engine = JSEngine::new();
    engine.eval(source).unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(
        engine.eval("seen.join(',')").unwrap().to_string(),
        "start,next,done"
    );
}
