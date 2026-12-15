use pixi_byte::{JSEngine, JSError, module_dependencies};

#[test]
fn derived_methods_capture_imports_and_keep_the_module_url() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
            var __pixi_module_imports__ = { "./dep.js": { n: 40 } };
            var __pixi_module_exports__ = {};
            "#,
        )
        .unwrap();
    let source = r#"
        import { n } from "./dep.js";
        class Base { value() { return n; } }
        class Sub extends Base {
            constructor() { super(); this.offset = 2; }
            value() { return super.value() + this.offset; }
            url() { return () => import.meta.url; }
        }
        export const instance = new Sub();
    "#;
    let url = "https://example.test/main.js";
    assert_eq!(module_dependencies(source).unwrap().imports, ["./dep.js"]);
    engine.eval_module_at(source, Some(url)).unwrap();
    let value = engine
        .eval("__pixi_module_exports__.instance.value()")
        .unwrap();
    assert_eq!(value.to_string(), "42");
    let module_url = engine
        .eval("__pixi_module_exports__.instance.url()()")
        .unwrap();
    assert_eq!(module_url.to_string(), url);
    assert_eq!(engine.eval("typeof n").unwrap().to_string(), "undefined");
}

#[test]
fn field_initializers_capture_module_locals_after_evaluation() {
    let mut engine = JSEngine::new();
    engine.eval("var __pixi_module_exports__ = {};").unwrap();
    engine
        .eval_module(
            r#"
            const n = 9;
            class Base { a = n; }
            export class Derived extends Base { b = this.a + n; }
            "#,
        )
        .unwrap();
    let value = engine
        .eval("new __pixi_module_exports__.Derived().b")
        .unwrap();
    assert_eq!(value.to_string(), "18");
}

#[test]
fn strict_primitive_writes_call_setters_and_throw_on_failure() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
            var count = 0;
            Object.defineProperty(Number.prototype, "sink", {
                set: function(v) { count = v; }
            });
            "#,
        )
        .unwrap();
    engine.eval_module("(42).sink = 3;").unwrap();
    assert_eq!(engine.eval("count").unwrap().to_string(), "3");
    engine.eval("(42).other = 4;").unwrap();
    assert!(matches!(
        engine.eval_module("(42).other = 4;"),
        Err(JSError::TypeError(_))
    ));
}
