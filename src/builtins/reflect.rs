//! Reflect 組み込みオブジェクト
//!
//! Reflect.construct を実装。newTarget の明示的な指定に対応。

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{JSError, JSResult};
use crate::value::JSValue;
use crate::value::jsobject::JSObject;
use crate::value::jsvalue::JsValueKind;
use crate::vm::VM;

fn is_constructor_value(value: &JSValue) -> bool {
    match value.kind() {
        JsValueKind::Function | JsValueKind::NativeFunction => true,
        JsValueKind::ArrowFunction => false,
        JsValueKind::BoundFunction => value
            .as_bound_function()
            .is_some_and(|bound| is_constructor_value(&bound.target)),
        JsValueKind::Object => {
            let object = value.as_object().unwrap();
            let borrowed = object.borrow();
            if !borrowed.get("__construct__").is_undefined() {
                return true;
            }
            let call = borrowed.get("__call__");
            matches!(
                call.kind(),
                JsValueKind::Function | JsValueKind::BoundFunction
            ) && is_constructor_value(&call)
        }
        _ => false,
    }
}

fn reflect_construct(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let target = args.get(1).cloned().unwrap_or(JSValue::undefined());

    if !is_constructor_value(&target) {
        return Err(JSError::TypeError(
            "Reflect.construct: target is not a constructor".to_string(),
        ));
    }

    let explicit_new_target = args.get(3).cloned();
    if let Some(ref nt) = explicit_new_target
        && !is_constructor_value(nt)
    {
        return Err(JSError::TypeError(
            "Reflect.construct: newTarget is not a constructor".to_string(),
        ));
    }

    let args_list = args.get(2).cloned().unwrap_or(JSValue::undefined());
    let Some(args_obj) = args_list.as_object() else {
        return Err(JSError::TypeError(
            "Reflect.construct: argumentsList must be an object".to_string(),
        ));
    };

    let raw_len = args_obj.borrow().get("length").to_number();
    let len = if raw_len.is_finite() && raw_len > 0.0 {
        raw_len.floor() as usize
    } else {
        0
    };
    let mut ctor_args = Vec::with_capacity(len);
    for i in 0..len {
        ctor_args.push(args_obj.borrow().get_index(i));
    }

    vm.construct_with_new_target(target, ctor_args, explicit_new_target, None)
}

fn reflect_target(args: &[JSValue]) -> JSResult<JSValue> {
    let target = args.get(1).cloned().unwrap_or(JSValue::undefined());
    match target.kind() {
        JsValueKind::Object
        | JsValueKind::Function
        | JsValueKind::ArrowFunction
        | JsValueKind::NativeFunction
        | JsValueKind::BoundFunction => Ok(target),
        _ => Err(JSError::TypeError(
            "Reflect target must be an object".to_string(),
        )),
    }
}

fn property_key(value: &JSValue) -> String {
    match value.as_string().or_else(|| value.symbol_key()) {
        Some(string) => string.to_string(),
        None => value.to_console_string(),
    }
}

/// `Reflect.get(target, key[, receiver])`: walks the target's prototype
/// chain (invoking getters with the receiver) so Proxy traps that return
/// `Reflect.get(target, key, receiver)` work. A distinct receiver that
/// is not the target still reads from the target, per spec.
fn reflect_get(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let target = reflect_target(&args)?;
    let key = args.get(2).cloned().unwrap_or(JSValue::undefined());
    let receiver = args.get(3).cloned().unwrap_or_else(|| target.clone());
    vm.get_property_with_receiver(&target, &key, &receiver)
}

/// `Reflect.set(target, key, value[, receiver])`: stores on the receiver
/// when one is given, per spec; a Proxy target's `set` trap receives it.
fn reflect_set(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let target = reflect_target(&args)?;
    let key = args.get(2).cloned().unwrap_or(JSValue::undefined());
    let value = args.get(3).cloned().unwrap_or(JSValue::undefined());
    let receiver = args.get(4).cloned().unwrap_or_else(|| target.clone());
    let ok = vm.set_property_with_receiver(&target, key, value, &receiver)?;
    Ok(JSValue::from_bool(ok))
}

/// `Reflect.has(target, key)`: prototype-chain membership test.
fn reflect_has(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let target = reflect_target(&args)?;
    let key = property_key(&args.get(2).cloned().unwrap_or(JSValue::undefined()));
    let found = match target.kind() {
        JsValueKind::Object => target.as_object().unwrap().borrow().has_property(&key),
        _ => vm
            .ensure_callable_object(&target)
            .is_some_and(|object| object.borrow().has_property(&key)),
    };
    Ok(JSValue::from_bool(found))
}

/// `Reflect.deleteProperty(target, key)`: deletes an own property.
fn reflect_delete_property(_vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let target = reflect_target(&args)?;
    let key = property_key(&args.get(2).cloned().unwrap_or(JSValue::undefined()));
    let deleted = match target.as_object() {
        Some(object) => object.borrow_mut().delete(&key),
        None => false,
    };
    Ok(JSValue::from_bool(deleted))
}

/// `Reflect.ownKeys(target)`: own property names of the target,
/// honouring Proxy `ownKeys` traps.
fn reflect_own_keys(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let target = reflect_target(&args)?;
    Ok(vm.own_keys_array(&target))
}

pub fn install(global: &Rc<RefCell<JSObject>>) {
    let mut reflect = JSObject::new();
    reflect.set(
        "construct".to_string(),
        JSValue::from_native_function(reflect_construct),
    );
    reflect.set(
        "get".to_string(),
        JSValue::from_native_function(reflect_get),
    );
    reflect.set(
        "set".to_string(),
        JSValue::from_native_function(reflect_set),
    );
    reflect.set(
        "has".to_string(),
        JSValue::from_native_function(reflect_has),
    );
    reflect.set(
        "deleteProperty".to_string(),
        JSValue::from_native_function(reflect_delete_property),
    );
    reflect.set(
        "ownKeys".to_string(),
        JSValue::from_native_function(reflect_own_keys),
    );

    global.borrow_mut().set(
        "Reflect".to_string(),
        JSValue::from_object(Rc::new(RefCell::new(reflect))),
    );
}
