use pixi_byte::{JSEngine, JSValue};

#[test]
fn symbol_properties_and_reflection_preserve_identity() {
    let mut engine = JSEngine::new();
    assert_eq!(
        engine
            .eval(
                r#"
        const a = Symbol("local:name"), b = Symbol.for("global");
        const obj = { [a]: 1, [b]: 2 };
        const syms = Object.getOwnPropertySymbols(obj);
        const keys = Reflect.ownKeys(obj);
        let count = 0;
        for (const k in obj) count++;
        count === 0 && syms.length === 2 && keys.length === 2 &&
            syms.includes(a) && keys.includes(b) && Reflect.get(obj, a) === 1 &&
            a.description === "local:name" && b["description"] === "global" &&
            Symbol().description === undefined && Symbol("").description === "" &&
            b.toString() === "Symbol(global)" && a.valueOf() === a
    "#
            )
            .unwrap(),
        JSValue::from_bool(true)
    );
}

#[test]
fn registered_symbols_are_not_element_names() {
    let mut engine = JSEngine::new();
    assert_eq!(
        engine
            .eval(
                r#"
        const mode = Symbol.for("react.strict_mode");
        function kind(type) {
            if (typeof type === "string") return "tag";
            if (type === Symbol.for("react.strict_mode")) return "mode";
            return "unknown";
        }
        kind(mode) === "mode" && typeof mode === "symbol" &&
            mode !== "@@symbol:react.strict_mode" &&
            String(mode) === "Symbol(react.strict_mode)" &&
            Symbol.keyFor(mode) === "react.strict_mode"
    "#
            )
            .unwrap(),
        JSValue::from_bool(true)
    );
}

#[test]
fn symbols_with_equal_descriptions_remain_distinct_keys() {
    let mut engine = JSEngine::new();
    assert_eq!(
        engine
            .eval(
                r#"
        const a = Symbol("k"), b = Symbol("k"), c = Symbol.for("k");
        const obj = { [a]: 1, [b]: 2, "Symbol(k)": 3 };
        obj[c] = 4;
        obj[a] === 1 && obj[b] === 2 && obj["Symbol(k)"] === 3 &&
            obj[Symbol.for("k")] === 4 && Symbol.keyFor(a) === undefined &&
            Object.keys(obj).length === 1 && JSON.stringify([a]) === "[null]" &&
            Object.prototype.toString.call(b) === "[object Symbol]"
    "#
            )
            .unwrap(),
        JSValue::from_bool(true)
    );
}
