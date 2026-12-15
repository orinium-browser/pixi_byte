use pixi_byte::JSEngine;

#[test]
fn module_this_is_undefined_and_classic_this_is_restored() {
    let mut engine = JSEngine::new();
    engine.eval("var topLevel; var classic = this;").unwrap();
    engine.eval_module("topLevel = this;").unwrap();
    assert_eq!(
        engine
            .eval("topLevel === undefined && this === classic")
            .unwrap()
            .to_string(),
        "true"
    );
}
