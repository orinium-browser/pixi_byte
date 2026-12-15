use pixi_byte::{JSEngine, module_dependencies};

#[test]
fn yield_without_an_operand_ends_at_a_delimiter_or_line_break() {
    for expr in [
        "yield,0",
        "(yield)",
        "[yield, 1]",
        "yield;",
        "yield",
        "yield\n42",
        "true ? yield : 0",
    ] {
        let src = format!("function* g(){{ {expr} }}");
        module_dependencies(&src).unwrap_or_else(|e| panic!("{src}: {e}"));
        let check = format!("{src}; let r = g().next(); !r.done && r.value === undefined;");
        assert_eq!(
            JSEngine::new().eval(&check).unwrap().to_string(),
            "true",
            "{src}"
        );
    }
    assert!(module_dependencies("function* g() {yield*;}").is_err());
    assert!(module_dependencies("function* g() {yield* [3];}").is_ok());
}
