use pixi_byte::JSEngine;

#[test]
fn imported_names_and_reexports_observe_writes_without_losing_shadowing() {
    let mut engine = JSEngine::new();
    engine
        .eval("var __pixi_module_imports__ = {}; var __pixi_module_exports__ = {};")
        .unwrap();
    engine
        .eval_module("export let n = 42; export function update() { n = n + 1; }")
        .unwrap();
    engine.eval("__pixi_module_imports__.source = __pixi_module_exports__; __pixi_module_exports__ = {};").unwrap();
    engine
        .eval_module("export { n as alias, update } from 'source';")
        .unwrap();
    engine.eval("__pixi_module_imports__.middle = __pixi_module_exports__; __pixi_module_exports__ = {};").unwrap();
    engine
        .eval_module(
            r#"
        import { alias as value, update } from 'middle';
        import * as ns from 'middle';
        function shadow(value) { return value; }
        export function read() { return [value, ns.alias, shadow(5)].join(','); }
        export function write() { value = 0; }
        export { update };
    "#,
        )
        .unwrap();
    assert_eq!(
        engine
            .eval("__pixi_module_exports__.read()")
            .unwrap()
            .to_string(),
        "42,42,5"
    );
    engine.eval("__pixi_module_exports__.update();").unwrap();
    assert_eq!(
        engine
            .eval("__pixi_module_exports__.read()")
            .unwrap()
            .to_string(),
        "43,43,5"
    );
    assert!(matches!(
        engine.eval("__pixi_module_exports__.write()"),
        Err(pixi_byte::JSError::TypeError(_))
    ));
}
