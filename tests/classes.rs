use pixi_byte::{JSEngine, JSValue};

fn class_expression_constructs_instances_and_calls_methods() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                const Box = class {
                    constructor(value = 3) { this.value = value; }
                    double() { return this.value * 2; }
                    static label() { return "box"; }
                };
                const box = new Box();
                Box.label() + ":" + box.double();
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("box:6".to_string()));
}

fn class_extends_and_super_constructor_preserve_prototype_chain() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Base {
                    constructor(value) { this.value = value; }
                    read() { return this.value; }
                }
                class Child extends Base {
                    constructor(value) { super(value + 1); }
                }
                const child = new Child(4);
                (child instanceof Child) + ":" + (child instanceof Base) + ":" + child.read();
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("true:true:5".to_string()));
}

fn bound_class_construction_uses_the_target_prototype_and_new_instance() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    constructor(value) { this.value = value; }
                    read() { return this.value; }
                }
                const wrongReceiver = {};
                const BoundBox = Box.bind(wrongReceiver, 7);
                const box = new BoundBox();
                (box instanceof Box) + ":" + box.read() + ":" + wrongReceiver.value;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("true:7:undefined".to_string()));
}

fn callable_object_constructor_uses_the_inner_function_prototype() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    constructor(value) { this.value = value; }
                    read() { return this.value; }
                }
                const WrappedBox = { __construct__: Box };
                const box = new WrappedBox(9);
                (box instanceof Box) + ":" + box.read();
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("true:9".to_string()));
}

fn callable_object_with_bound_constructor_preserves_class_construction() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    constructor(value) { this.value = value; }
                    read() { return this.value; }
                }
                const wrongReceiver = {};
                const WrappedBox = {
                    __construct__: Box.bind(wrongReceiver, 11),
                    prototype: Object.create(null)
                };
                const box = new WrappedBox();
                (box instanceof Box) + ":" + box.read() + ":" + wrongReceiver.value;
            "#,
        )
        .unwrap();

    assert_eq!(
        result,
        JSValue::from_string("true:11:undefined".to_string())
    );
}

fn callable_object_exposes_inner_class_properties_and_is_constructible() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    constructor(value) { this.value = value; }
                    read() { return this.value; }
                }
                Box.prototype.isComponent = true;
                const WrappedBox = { __call__: Box };
                const box = new WrappedBox(15);
                WrappedBox.name + ":" + WrappedBox.prototype.isComponent + ":" +
                    (box instanceof Box) + ":" + box.read();
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("Box:true:true:15".to_string()));
}

fn anonymous_class_expression_can_extend_a_base_class() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                const Base = class { read() { return 4; } };
                const Child = class extends Base {};
                new Child().read();
            "#,
        )
        .unwrap();
    assert_eq!(result, JSValue::from_number(4.0));
}

fn implicit_derived_constructor_forwards_arguments_to_base_class() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Base {
                    constructor(value) { this.value = value; }
                }
                class Middle extends Base {}
                class Child extends Middle {
                    constructor(value) { super(value); }
                }
                new Child("ready").value;
            "#,
        )
        .unwrap();
    assert_eq!(result, JSValue::from_string("ready".to_string()));
}

fn super_method_calls_use_the_derived_instance_as_receiver() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Base {
                    read(suffix) { return this.value + suffix; }
                }
                class Child extends Base {
                    constructor() { super(); this.value = "child"; }
                    read(...suffix) { return super.read(...suffix); }
                }
                new Child().read("-base");
            "#,
        )
        .unwrap();
    assert_eq!(result, JSValue::from_string("child-base".to_string()));
}

fn async_method_and_await_are_accepted_in_synchronous_mode() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
                let out;
                class Reader {
                    async read(value) { return await value; }
                }
                new Reader().read(4).then(function (v) { out = v; });
            "#,
        )
        .unwrap();
    engine.run_jobs().unwrap();
    assert_eq!(engine.eval("out").unwrap(), JSValue::from_number(4.0));
}

fn async_function_expression_returns_a_promise() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                const read = async function(value) { return await value; };
                read(4) instanceof Promise;
            "#,
        )
        .unwrap();
    assert_eq!(result, JSValue::from_bool(true));
}

fn generator_method_collects_yielded_values() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Values {
                    *items() {
                        yield 1;
                        yield 2;
                    }
                }
                let total = 0;
                for (let value of new Values().items()) total = total + value;
                total;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_number(3.0));
}

fn generator_function_collects_yielded_values() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                function* values() {
                    yield 2;
                    yield 3;
                }
                let total = 0;
                for (let value of values()) total = total + value;
                total;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_number(5.0));
}

fn generator_functions_return_iterator_result_objects() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                function* values() { yield 2; yield 3; }
                const iterator = values();
                const first = iterator.next();
                const second = iterator.next();
                const done = iterator.next();
                first.value + second.value + ":" + first.done + ":" + done.done;
            "#,
        )
        .unwrap();
    assert_eq!(result, JSValue::from_string("5:false:true".to_string()));
}

fn generator_function_expressions_return_iterators() {
    let mut engine = JSEngine::new();
    assert_eq!(
        engine
            .eval("function run() { const values = function* () { yield 4; }; const iterator = values(); const key = 'next'; return iterator[key]().value; } run();")
            .unwrap(),
        JSValue::from_number(4.0)
    );
}

fn generator_can_yield_a_regular_expression_literal() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                function* values() { yield /a/; }
                values()[0].test("a");
            "#,
        )
        .unwrap();
    assert_eq!(result, JSValue::from_bool(true));
}

fn method_parameters_support_destructuring_and_defaults() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Cache {
                    read({ value: value = 4 } = {}) { return value; }
                }
                const cache = new Cache();
                cache.read() + cache.read({ value: 3 });
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_number(7.0));
}

fn class_accessors_are_invoked_as_properties() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    constructor() { this.value = 2; }
                    get doubled() { return this.value * 2; }
                    set doubled(value) { this.value = value / 2; }
                    static get label() { return "box"; }
                }
                const box = new Box();
                box.doubled = 10;
                Box.label + ":" + box.value + ":" + box.doubled;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("box:5:10".to_string()));
}

fn instance_fields_are_initialized_on_construction() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    value = 3;
                    label = "L";
                    unset;
                }
                const box = new Box();
                box.value + ":" + box.label + ":" + box.unset;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("3:L:undefined".to_string()));
}

fn static_fields_are_defined_on_the_class() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    static count = 2;
                    static dismiss = async () => {};
                }
                Box.count + ":" + typeof Box.dismiss;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("2:function".to_string()));
}

fn computed_instance_fields_resolve_their_key() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                const key = "computed";
                class Box {
                    [key] = 7;
                }
                new Box().computed;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_number(7.0));
}

fn derived_class_instance_fields_run_after_super_constructor() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Base {
                    constructor() { this.tag = "base"; }
                }
                class Child extends Base {
                    x = 5;
                    constructor() {
                        super();
                        this.y = 6;
                    }
                }
                const child = new Child();
                child.tag + ":" + child.x + ":" + child.y;
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("base:5:6".to_string()));
}

fn object_async_method_shorthand_parses_as_a_method() {
    let mut engine = JSEngine::new();
    engine
        .eval(
            r#"
                let out;
                const o = {
                    async double(x) { return x * 2; },
                    after: true,
                };
                o.double(21).then(function (v) { out = v + ":" + o.after; });
            "#,
        )
        .unwrap();
    engine.run_jobs().unwrap();

    assert_eq!(
        engine.eval("out").unwrap(),
        JSValue::from_string("42:true".to_string())
    );
}

fn private_class_fields_and_methods_are_accessible_via_their_names() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                class Box {
                    #secret = 7;
                    static #brand = "B";
                    #reveal() { return this.#secret; }
                    static reveal() { return Box.#brand; }
                }
                const box = new Box();
                box.#reveal() + ":" + Box.reveal();
            "#,
        )
        .unwrap();

    assert_eq!(result, JSValue::from_string("7:B".to_string()));
}

#[test]
fn suite_class_syntax_1() {
    class_expression_constructs_instances_and_calls_methods();
    class_extends_and_super_constructor_preserve_prototype_chain();
    bound_class_construction_uses_the_target_prototype_and_new_instance();
    callable_object_constructor_uses_the_inner_function_prototype();
}

#[test]
fn suite_class_syntax_2() {
    callable_object_with_bound_constructor_preserves_class_construction();
    callable_object_exposes_inner_class_properties_and_is_constructible();
    anonymous_class_expression_can_extend_a_base_class();
    implicit_derived_constructor_forwards_arguments_to_base_class();
}

#[test]
fn suite_class_syntax_3() {
    super_method_calls_use_the_derived_instance_as_receiver();
    async_method_and_await_are_accepted_in_synchronous_mode();
    async_function_expression_returns_a_promise();
    generator_method_collects_yielded_values();
}

#[test]
fn suite_class_syntax_4() {
    generator_function_collects_yielded_values();
    generator_functions_return_iterator_result_objects();
    generator_function_expressions_return_iterators();
    generator_can_yield_a_regular_expression_literal();
}

#[test]
fn suite_class_syntax_5() {
    method_parameters_support_destructuring_and_defaults();
    class_accessors_are_invoked_as_properties();
    instance_fields_are_initialized_on_construction();
    static_fields_are_defined_on_the_class();
}

#[test]
fn suite_class_syntax_6() {
    computed_instance_fields_resolve_their_key();
    derived_class_instance_fields_run_after_super_constructor();
    object_async_method_shorthand_parses_as_a_method();
    private_class_fields_and_methods_are_accessible_via_their_names();
}
