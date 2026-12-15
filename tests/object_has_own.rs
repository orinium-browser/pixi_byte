use pixi_byte::JSEngine;

#[test]
fn has_own_works_with_inherited_shadowed_and_symbol_keys() {
    let src = r#"
        const own = Object.hasOwn;
        const obj = Object.create({ inherited: true });
        const symbol = Symbol("key");
        obj[symbol] = 1;
        obj.hasOwnProperty = null;
        const plain = Object.create(null);
        plain.x = undefined;
        [own(obj, "inherited"), Object.hasOwn(obj, "hasOwnProperty"),
         own(plain, "x"), own(obj, symbol), Object.hasOwn(Object, "hasOwn")].join(",");
    "#;
    assert_eq!(
        JSEngine::new().eval(src).unwrap().to_string(),
        "false,true,true,true,true"
    );
}

#[test]
fn has_own_uses_property_keys_and_rejects_nullish_values() {
    let src = r#"
        let errors = 0;
        for (const value of [null, undefined]) {
            try { Object.hasOwn(value, "x"); } catch (e) { if (e.name === "TypeError") errors++; }
        }
        [Object.hasOwn("🎵", 1), Object.hasOwn("ab", "01"), Object.hasOwn({undefined: 1}),
         Object.hasOwn([true], 0), Object.hasOwn(1, "valueOf"), errors].join(",");
    "#;
    assert_eq!(
        JSEngine::new().eval(src).unwrap().to_string(),
        "true,false,true,true,false,2"
    );
}
