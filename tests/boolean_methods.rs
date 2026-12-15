use pixi_byte::JSEngine;

#[test]
fn boolean_primitives_use_their_prototype_for_direct_and_computed_access() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
        const name = "valueOf";
        Boolean.prototype.describe = function() { return this.toString(); };
        [false.toString(), true[name](), typeof false[name], typeof true.toString,
          (false).describe(), (true)["toString"]()].join(",");
    "#,
        )
        .unwrap();
    assert_eq!(
        result.to_string(),
        "false,true,function,function,false,true"
    );
}
