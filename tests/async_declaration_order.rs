use pixi_byte::JSEngine;

fn run(script: &str) -> String {
    let mut engine = JSEngine::new();
    engine.eval(script).unwrap();
    engine.run_jobs().unwrap();
    engine.eval("seen.join(',')").unwrap().to_string()
}

#[test]
fn awaited_declarators_see_earlier_bindings_and_preserve_nested_commas() {
    let trace = run(r#"
        let seen = [];
        function record(a, b) { seen.push(a + b); return Promise.resolve(a + b); }
        async function f() {
            const {a, b} = {a: 1, b: 2}, x = await record(a, b),
                  y = x + 1, z = await record(x, y);
            seen.push(z);
        }
        f();
    "#);
    assert_eq!(trace, "3,7,7");
}

#[test]
fn awaited_branch_reads_the_resolved_binding_only_when_selected() {
    let trace = run(r#"
        let seen = [];
        async function load(lang) { seen.push("load-" + lang); return lang; }
        async function init(lang) {
            let opts = {}, code = await Promise.resolve(lang), local = code === "en",
                value = local ? "builtin" : await load(code);
            seen.push(value);
        }
        init("en").then(() => init("ja"));
    "#);
    assert_eq!(trace, "builtin,load-ja,ja");
}

#[test]
fn conditional_initializer_keeps_const_and_the_following_statements() {
    let trace = run(r#"
        let seen = [];
        function record(v) { seen.push(v); return v; }
        async function f(flag) {
            const answer = flag ? await record(1) : await record(2);
            seen.push(answer + 10);
        }
        f(false);
    "#);
    assert_eq!(trace, "2,12");
}
