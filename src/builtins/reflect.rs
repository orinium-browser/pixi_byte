//! Reflect 組み込みオブジェクト
//!
//! Reflect.construct を実装。newTarget の明示的な指定に対応。

use std::cell::RefCell;
use std::rc::Rc;

use crate::error::{JSError, JSResult};
use crate::value::JSValue;
use crate::value::jsobject::JSObject;
use crate::vm::VM;

fn reflect_construct(vm: &mut VM, args: Vec<JSValue>) -> JSResult<JSValue> {
    let target = args.get(1).cloned().unwrap_or(JSValue::undefined());

    // target は呼び出し可能でなければならない
    if !target.is_callable() {
        return Err(JSError::TypeError(
            "Reflect.construct: target is not callable".to_string(),
        ));
    }

    // newTarget（省略時は target）
    let new_target = args.get(3).cloned().unwrap_or_else(|| target.clone());

    // newTarget は呼び出し可能かつ prototype を持つオブジェクトでなければならない
    let new_target_object = new_target
        .as_object()
        .ok_or_else(|| {
            JSError::TypeError(
                "Reflect.construct: newTarget must be an object".to_string(),
            )
        })?;

    let prototype = new_target_object
        .borrow()
        .get("prototype")
        .as_object()
        .ok_or_else(|| {
            JSError::TypeError(
                "Reflect.construct: newTarget has no prototype".to_string(),
            )
        })?;

    // this を newTarget.prototype で作成
    let this = JSValue::from_object(Rc::new(RefCell::new(JSObject::with_prototype(Some(
        Rc::clone(&prototype),
    )))));

    // argumentsList（配列風オブジェクト）を Vec<JSValue> に変換
    let args_list = args.get(2).cloned().unwrap_or(JSValue::undefined());
    let mut ctor_args = Vec::new();

    if args_list.is_object() {
        let args_obj = args_list.as_object().unwrap();
        let len = args_obj.borrow().get("length").to_number() as usize;
        for i in 0..len {
            ctor_args.push(args_obj.borrow().get_index(i));
        }
    }

    // newTarget を設定してコンストラクタを呼び出し
    let result = vm.call_with_new_target(target, this.clone(), ctor_args, new_target)?;

    // 結果がオブジェクトならそれを返し、そうでなければ this を返す
    Ok(match result.kind() {
        crate::value::jsvalue::JsValueKind::Object
        | crate::value::jsvalue::JsValueKind::Function
        | crate::value::jsvalue::JsValueKind::ArrowFunction
        | crate::value::jsvalue::JsValueKind::NativeFunction
        | crate::value::jsvalue::JsValueKind::BoundFunction => result,
        _ => this,
    })
}

pub fn install(global: &Rc<RefCell<JSObject>>) {
    let mut reflect = JSObject::new();
    reflect.set(
        "construct".to_string(),
        JSValue::from_native_function(reflect_construct),
    );

    global.borrow_mut().set(
        "Reflect".to_string(),
        JSValue::from_object(Rc::new(RefCell::new(reflect))),
    );
}
