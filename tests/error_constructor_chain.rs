use pixi_byte::JSEngine;

#[test]
fn native_error_constructors_inherit_from_error_and_have_own_names() {
    let mut engine = JSEngine::new();
    let value = engine.eval(r#"
        const constructors = [EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError];
        Error.name === "Error" && constructors.every(C =>
            Object.getPrototypeOf(C) === Error &&
            typeof C === "function" &&
            C.name === C.prototype.name &&
            (new C("test")).constructor === C &&
            Object.getPrototypeOf(C.prototype) === Error.prototype &&
            !Object.getOwnPropertyDescriptor(C, "name").enumerable &&
            !Object.getOwnPropertyDescriptor(C, "name").writable &&
            Object.getOwnPropertyDescriptor(C, "name").configurable
        )
    "#).unwrap();
    assert_eq!(value.to_string(), "true");
}
