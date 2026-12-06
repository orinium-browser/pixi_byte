//! `import.meta` — bundled ES modules resolve their assets against it
//! (`new URL(asset, import.meta.url)`), so the URL has to follow the script
//! that is currently running.

use pixi_byte::{JSEngine, JSValue};

#[test]
fn import_meta_url_comes_from_the_host() {
    let mut engine = JSEngine::new();
    assert_eq!(
        engine
            .eval("import.meta.url")
            .expect("import.meta is readable before any host script"),
        JSValue::from_string("about:blank".to_string())
    );

    engine
        .vm_mut()
        .set_import_meta_url("https://example.test/assets/app.js");
    assert_eq!(
        engine.eval("import.meta.url").unwrap(),
        JSValue::from_string("https://example.test/assets/app.js".to_string())
    );
}

#[test]
fn import_meta_resolves_a_relative_asset() {
    let mut engine = JSEngine::new();
    engine
        .vm_mut()
        .set_import_meta_url("https://example.test/assets/app.js");
    let result = engine
        .eval(
            r#"
                const base = import.meta.url;
                const dir = base.slice(0, base.lastIndexOf("/") + 1);
                dir + "media/theme.mp3";
            "#,
        )
        .unwrap();
    assert_eq!(
        result,
        JSValue::from_string("https://example.test/assets/media/theme.mp3".to_string())
    );
}

#[test]
fn import_meta_object_identity_is_stable() {
    let mut engine = JSEngine::new();
    let result = engine
        .eval(
            r#"
                const meta = import.meta;
                const store = {};
                store.meta = meta;
                store.meta === import.meta && typeof meta.url === "string";
            "#,
        )
        .unwrap();
    assert_eq!(result, JSValue::from_bool(true));
}
