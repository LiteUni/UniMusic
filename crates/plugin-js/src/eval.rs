use std::cell::Cell;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plugin_types::PluginMeta;
use quickjs_oxide::engine::api::core::{
    CallableRef, Context, JsString, ObjectRef, OrdinaryPropertyDescriptor, PromiseState, Runtime,
    RuntimeError, Value,
};

use crate::error::{clean_js_error_output, format_runtime_error};
use crate::worker::FetchCompletion;

const MAX_JSON_DEPTH: usize = 64;

pub(crate) struct PendingCall {
    pub(crate) plugin_id: u32,
    pub(crate) promise: ObjectRef,
    pub(crate) deadline: Instant,
    pub(crate) reply: mpsc::Sender<Result<String, String>>,
}

pub(crate) struct DeadlineGuard<'a> {
    runtime: &'a Runtime,
    deadline: &'a Cell<Option<Instant>>,
}

impl<'a> DeadlineGuard<'a> {
    pub(crate) fn arm(
        runtime: &'a Runtime,
        deadline: &'a Cell<Option<Instant>>,
        limit: Instant,
    ) -> Self {
        deadline.set(Some(limit));
        Self { runtime, deadline }
    }
}

impl Drop for DeadlineGuard<'_> {
    fn drop(&mut self) {
        self.deadline.set(None);
        self.runtime.interrupt_handle().clear();
    }
}

pub(crate) fn run_jobs_until(
    runtime: &Runtime,
    deadline: &Cell<Option<Instant>>,
    limit: Instant,
) -> Result<(), RuntimeError> {
    let _guard = DeadlineGuard::arm(runtime, deadline, limit);
    runtime.run_jobs()
}

pub(crate) fn set_own_data_property(
    runtime: &Runtime,
    context: &Context,
    object: &ObjectRef,
    name: &str,
    value: Value,
) -> Result<(), RuntimeError> {
    let key = runtime.intern_property_key(name)?;
    let desc = OrdinaryPropertyDescriptor::data(value, true, true, true);
    let _ = context.define_own_property(object, &key, &desc)?;
    Ok(())
}

pub(crate) fn json_to_js_value(
    runtime: &Runtime,
    context: &Context,
    val: &serde_json::Value,
    depth: usize,
) -> Result<Value, RuntimeError> {
    if depth >= MAX_JSON_DEPTH {
        return Err(RuntimeError::Invariant("JSON nesting limit exceeded"));
    }
    match val {
        serde_json::Value::Null => Ok(Value::Null),
        serde_json::Value::Bool(b) => Ok(Value::Bool(*b)),
        serde_json::Value::Number(num) => Ok(num
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .map_or_else(|| Value::number(num.as_f64().unwrap_or(0.0)), Value::Int)),
        serde_json::Value::String(s) => Ok(Value::String(JsString::try_from_utf8(s)?)),
        serde_json::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_js_value(runtime, context, item, depth + 1)?);
            }
            context.new_array_from_values(out).map(Value::Object)
        }
        serde_json::Value::Object(map) => {
            let obj = context.new_object()?;
            for (k, v) in map {
                let js_val = json_to_js_value(runtime, context, v, depth + 1)?;
                set_own_data_property(runtime, context, &obj, k, js_val)?;
            }
            Ok(Value::Object(obj))
        }
    }
}

pub(crate) fn string_map_to_js_object(
    runtime: &Runtime,
    context: &Context,
    map: &HashMap<String, String>,
) -> Result<ObjectRef, RuntimeError> {
    let obj = context.new_object_with_prototype(None)?;
    for (k, v) in map {
        let js_val = Value::String(JsString::try_from_utf8(v)?);
        set_own_data_property(runtime, context, &obj, k, js_val)?;
    }
    Ok(obj)
}

pub(crate) fn build_fetch_response_object(
    runtime: &Runtime,
    context: &Context,
    completion: &FetchCompletion,
    want_array_buffer: bool,
) -> Result<ObjectRef, RuntimeError> {
    let obj = context.new_object_with_prototype(None)?;
    set_own_data_property(
        runtime,
        context,
        &obj,
        "status",
        Value::Int(i32::from(completion.status)),
    )?;
    set_own_data_property(
        runtime,
        context,
        &obj,
        "statusText",
        Value::String(JsString::try_from_utf8(&completion.status_text)?),
    )?;
    let headers_obj = string_map_to_js_object(runtime, context, &completion.headers)?;
    set_own_data_property(
        runtime,
        context,
        &obj,
        "headers",
        Value::Object(headers_obj),
    )?;

    let body_data = if want_array_buffer {
        Value::Object(context.new_array_buffer(&completion.body_bytes)?)
    } else if let Ok(text) = std::str::from_utf8(&completion.body_bytes) {
        Value::String(JsString::try_from_utf8(text)?)
    } else {
        let lossy = String::from_utf8_lossy(&completion.body_bytes);
        Value::String(JsString::try_from_utf8(&lossy)?)
    };
    set_own_data_property(runtime, context, &obj, "bodyData", body_data)?;

    if let Some(ref err) = completion.error {
        set_own_data_property(
            runtime,
            context,
            &obj,
            "error",
            Value::String(JsString::try_from_utf8(err)?),
        )?;
    }
    if let Some(ref code) = completion.code {
        set_own_data_property(
            runtime,
            context,
            &obj,
            "code",
            Value::String(JsString::try_from_utf8(code)?),
        )?;
    }
    Ok(obj)
}

pub(crate) fn lookup_global_callable(
    runtime: &Runtime,
    context: &Context,
    name: &str,
) -> Result<CallableRef, String> {
    let global = context
        .global_object()
        .map_err(|err| format_runtime_error(runtime, err))?;
    let key = runtime
        .intern_property_key(name)
        .map_err(|err| format_runtime_error(runtime, err))?;
    let Value::Object(obj) = context
        .get_property(&global, &key)
        .map_err(|err| format_runtime_error(runtime, err))?
    else {
        return Err(format!("global {name} is not an object"));
    };
    context
        .as_callable(&obj)
        .map_err(|err| format_runtime_error(runtime, err))?
        .ok_or_else(|| format!("global {name} is not callable"))
}

pub(crate) fn compile_plugin(
    runtime: &Runtime,
    context: &Context,
    compile_fn: &CallableRef,
    id: u32,
    source: &str,
    user_vars: &HashMap<String, String>,
) -> Result<PluginMeta, String> {
    let js_source =
        JsString::try_from_utf8(source).map_err(|err| format_runtime_error(runtime, err))?;
    let js_vars = string_map_to_js_object(runtime, context, user_vars)
        .map_err(|err| format_runtime_error(runtime, err))?;
    let value = context
        .call(
            compile_fn,
            Value::Undefined,
            &[
                Value::Float(f64::from(id)),
                Value::String(js_source),
                Value::Object(js_vars),
            ],
        )
        .map_err(|err| format_runtime_error(runtime, err))?;
    runtime
        .run_jobs()
        .map_err(|err| format_runtime_error(runtime, err))?;
    let json = context
        .to_js_string(&value)
        .map_err(|err| format_runtime_error(runtime, err))?
        .to_utf8_lossy();
    serde_json::from_str(&json).map_err(|err| format!("invalid compiled metadata: {err}"))
}

pub(crate) fn set_plugin_variables(
    runtime: &Runtime,
    context: &Context,
    set_vars_fn: &CallableRef,
    id: u32,
    user_vars: &HashMap<String, String>,
) -> Result<(), String> {
    let js_vars = string_map_to_js_object(runtime, context, user_vars)
        .map_err(|err| format_runtime_error(runtime, err))?;
    context
        .call(
            set_vars_fn,
            Value::Undefined,
            &[Value::Float(f64::from(id)), Value::Object(js_vars)],
        )
        .map_err(|err| format_runtime_error(runtime, err))?;
    Ok(())
}

pub(crate) fn unload_plugin(context: &Context, unload_fn: &CallableRef, id: u32) {
    let _ = context.call(unload_fn, Value::Undefined, &[Value::Float(f64::from(id))]);
}

pub(crate) fn invoke_plugin_method(
    runtime: &Runtime,
    context: &Context,
    call_fn: &CallableRef,
    id: u32,
    method: &str,
    args: &serde_json::Value,
) -> Result<ObjectRef, String> {
    let js_method =
        JsString::try_from_utf8(method).map_err(|err| format_runtime_error(runtime, err))?;
    let js_args = json_to_js_value(runtime, context, args, 0)
        .map_err(|err| format_runtime_error(runtime, err))?;
    let Value::Object(promise) = context
        .call(
            call_fn,
            Value::Undefined,
            &[
                Value::Float(f64::from(id)),
                Value::String(js_method),
                js_args,
            ],
        )
        .map_err(|err| format_runtime_error(runtime, err))?
    else {
        return Err("__unimusic_call did not return a promise".to_owned());
    };
    runtime
        .run_jobs()
        .map_err(|err| format_runtime_error(runtime, err))?;
    Ok(promise)
}

pub(crate) fn drain_settled_calls(
    runtime: &Runtime,
    context: &Context,
    deadline: &Cell<Option<Instant>>,
    active_calls: &mut Vec<PendingCall>,
) {
    let now = Instant::now();
    let mut idx = 0;
    while idx < active_calls.len() {
        let snapshot = match runtime.promise_snapshot(&active_calls[idx].promise) {
            Ok(Some(snap)) => snap,
            Ok(None) => {
                // PendingCall owns an independent reply channel, so O(1) swap_remove is safe
                let call = active_calls.swap_remove(idx);
                let _ = call.reply.send(Err("expected promise".to_owned()));
                continue;
            }
            Err(err) => {
                let msg = format_runtime_error(runtime, err);
                let call = active_calls.swap_remove(idx);
                let _ = call.reply.send(Err(msg));
                continue;
            }
        };
        match snapshot.state() {
            PromiseState::Pending => {
                if now >= active_calls[idx].deadline {
                    let call = active_calls.swap_remove(idx);
                    let _ = call.reply.send(Err("plugin call timed out".to_owned()));
                } else {
                    idx += 1;
                }
            }
            PromiseState::Fulfilled => {
                let call = active_calls.swap_remove(idx);
                let res = match snapshot.result() {
                    Value::String(js_str) => Ok(js_str.to_utf8_lossy()),
                    other => {
                        let guard = DeadlineGuard::arm(
                            runtime,
                            deadline,
                            Instant::now() + Duration::from_millis(200),
                        );
                        let conv = context
                            .to_js_string(other)
                            .map(|js_str| js_str.to_utf8_lossy())
                            .map_err(|err| format_runtime_error(runtime, err));
                        drop(guard);
                        conv
                    }
                };
                let _ = call.reply.send(res);
            }
            PromiseState::Rejected => {
                let call = active_calls.swap_remove(idx);
                let reason = runtime.print_value(snapshot.result()).map_or_else(
                    |_| "rejected promise".to_owned(),
                    |raw| clean_js_error_output(&raw),
                );
                let _ = call.reply.send(Err(reason));
            }
        }
    }
}
