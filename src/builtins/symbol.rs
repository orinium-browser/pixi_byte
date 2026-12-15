//! Symbol primitives and the shared symbol registry.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{JSError, JSResult};
use crate::value::JSValue;
use crate::value::jsobject::{JSObject, Property};
use crate::vm::VM;

static NEXT_SYMBOL_ID: AtomicU64 = AtomicU64::new(1);
// Object property storage uses strings. Keep the two identity domains
// distinct and preserve the description when reflecting keys back to JS.
const LOCAL: &str = "\0symbol:local:";
const GLOBAL: &str = "\0symbol:global:";

pub(crate) fn is_key(key: &str) -> bool {
    key.starts_with(LOCAL) || key.starts_with(GLOBAL)
}

pub(crate) fn from_key(key: String) -> JSValue {
    if let Some(rest) = key.strip_prefix(LOCAL) {
        let description = rest.split_once(':').map(|(_, text)| text.to_string());
        JSValue::from_symbol(key, description)
    } else if let Some(name) = key.strip_prefix(GLOBAL) {
        let description = name.to_string();
        JSValue::from_symbol(key, Some(description))
    } else {
        JSValue::from_string(key)
    }
}

pub(crate) fn property(value: &JSValue, key: &str) -> JSValue {
    match key {
        "description" => value
            .symbol_description()
            .map(JSValue::from_str)
            .unwrap_or(JSValue::undefined()),
        "toString" => JSValue::from_native_function(|_, args| {
            let symbol = args
                .first()
                .filter(|v| v.symbol_key().is_some())
                .ok_or_else(|| JSError::TypeError("Expected Symbol receiver".into()))?;
            Ok(JSValue::from_string(symbol.to_console_string()))
        }),
        "valueOf" => JSValue::from_native_function(|_, args| {
            args.first()
                .filter(|v| v.symbol_key().is_some())
                .cloned()
                .ok_or_else(|| JSError::TypeError("Expected Symbol receiver".into()))
        }),
        _ => JSValue::undefined(),
    }
}

fn symbol_constructor(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let description = match args.get(1) {
        Some(value) if !value.is_undefined() => Some(vm.to_string_value(value.clone())?),
        _ => None,
    };
    let id = NEXT_SYMBOL_ID.fetch_add(1, Ordering::Relaxed);
    let key = match description.as_deref() {
        Some(text) => format!("{LOCAL}{id}:{text}"),
        None => format!("{LOCAL}{id}"),
    };
    Ok(JSValue::from_symbol(key, description))
}

fn symbol_for(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let key = vm.to_string_value(args.get(1).cloned().unwrap_or(JSValue::undefined()))?;
    Ok(JSValue::from_symbol(format!("{GLOBAL}{key}"), Some(key)))
}

fn symbol_key_for(_vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let key = args
        .get(1)
        .and_then(JSValue::symbol_key)
        .ok_or_else(|| JSError::TypeError("Symbol.keyFor requires a symbol".into()))?;
    Ok(key
        .strip_prefix(GLOBAL)
        .map(JSValue::from_str)
        .unwrap_or(JSValue::undefined()))
}

/// Installs the global Symbol registry namespace.
pub fn install(global: &Rc<RefCell<JSObject>>) {
    let mut symbol = JSObject::new();
    symbol.set(
        "__call__".to_string(),
        JSValue::from_native_function(symbol_constructor),
    );
    symbol.set("for".to_string(), JSValue::from_native_function(symbol_for));
    symbol.set(
        "keyFor".into(),
        JSValue::from_native_function(symbol_key_for),
    );
    symbol.define_property(
        "iterator".to_string(),
        Property::read_only(JSValue::from_string("@@iterator".to_string())),
    );
    symbol.define_property(
        "toStringTag".to_string(),
        Property::read_only(JSValue::from_string("@@toStringTag".to_string())),
    );
    symbol.define_property(
        "toPrimitive".to_string(),
        Property::read_only(JSValue::from_string("@@toPrimitive".to_string())),
    );
    global.borrow_mut().set(
        "Symbol".to_string(),
        JSValue::from_object(Rc::new(RefCell::new(symbol))),
    );
}
