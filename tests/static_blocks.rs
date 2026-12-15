use pixi_byte::{JSEngine, module_dependencies};

#[test]
fn static_blocks_run_once_in_field_order_with_the_class_as_receiver() {
    let src = r#"
      class Base { static read() { return this.first; } }
      let hits = 0;
      class Child extends Base {
        static first = 40;
        static { let n = 2; this.answer = super.read() + n; hits++; }
        static saved = Child.answer;
        static { let n = 5; this.answer += n; }
      }
      new Child();
      [hits, Child.saved, Child.answer, typeof n].join(",");
    "#;
    module_dependencies(src).unwrap();
    assert_eq!(
        JSEngine::new().eval(src).unwrap().to_string(),
        "1,42,47,undefined"
    );
}

#[test]
fn class_expression_accepts_an_empty_static_block() {
    let mut engine = JSEngine::new();
    engine.eval_module("const Example = class { static {} static { this.key = 7; } }; if (Example.key !== 7) throw 'wrong';").unwrap();
}
