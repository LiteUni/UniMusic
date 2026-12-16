use std::cell::Cell;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plugin_types::PluginMeta;
use quickjs_oxide::engine::api::core::{
    CallableRef, Context, JsString, ObjectRef, PromiseState, Runtime, RuntimeError, Value,
};

use crate::error::{clean_js_error_output, format_runtime_error};

pub(crate) struct PendingCall {
    pub(crate) promise: ObjectRef,
    pub(crate) deadline: Instant,
    pub(crate) reply: mpsc::Sender<Result<serde_json::Value, String>>,
}

pub(crate) fn run_jobs_bounded(
    runtime: &Runtime,
    deadline: &Cell<Option<Instant>>,
    timeout: Duration,
) -> Result<(), RuntimeError> {
    deadline.set(Some(Instant::now() + timeout));
    let res = runtime.run_jobs();
    deadline.set(None);
    runtime.interrupt_handle().clear();
    res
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
    user_vars_json: &str,
) -> Result<PluginMeta, String> {
    let js_source =
        JsString::try_from_utf8(source).map_err(|err| format_runtime_error(runtime, err))?;
    let js_vars = JsString::try_from_utf8(user_vars_json)
        .map_err(|err| format_runtime_error(runtime, err))?;
    let value = context
        .call(
            compile_fn,
            Value::Undefined,
            &[
                Value::Float(f64::from(id)),
                Value::String(js_source),
                Value::String(js_vars),
            ],
        )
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
    user_vars_json: &str,
) -> Result<(), String> {
    let js_vars = JsString::try_from_utf8(user_vars_json)
        .map_err(|err| format_runtime_error(runtime, err))?;
    context
        .call(
            set_vars_fn,
            Value::Undefined,
            &[Value::Float(f64::from(id)), Value::String(js_vars)],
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
    args_json: &str,
) -> Result<ObjectRef, String> {
    let js_method =
        JsString::try_from_utf8(method).map_err(|err| format_runtime_error(runtime, err))?;
    let js_args =
        JsString::try_from_utf8(args_json).map_err(|err| format_runtime_error(runtime, err))?;
    let Value::Object(promise) = context
        .call(
            call_fn,
            Value::Undefined,
            &[
                Value::Float(f64::from(id)),
                Value::String(js_method),
                Value::String(js_args),
            ],
        )
        .map_err(|err| format_runtime_error(runtime, err))?
    else {
        return Err("__unimusic_call did not return a promise".to_owned());
    };
    let _ = runtime.run_jobs();
    Ok(promise)
}

pub(crate) fn drain_settled_calls(
    runtime: &Runtime,
    context: &Context,
    active_calls: &mut Vec<PendingCall>,
) {
    let now = Instant::now();
    let mut idx = 0;
    while idx < active_calls.len() {
        let snapshot = match runtime.promise_snapshot(&active_calls[idx].promise) {
            Ok(Some(snap)) => snap,
            Ok(None) => {
                let call = active_calls.remove(idx);
                let _ = call.reply.send(Err("expected promise".to_owned()));
                continue;
            }
            Err(err) => {
                let msg = format_runtime_error(runtime, err);
                let call = active_calls.remove(idx);
                let _ = call.reply.send(Err(msg));
                continue;
            }
        };
        match snapshot.state() {
            PromiseState::Pending => {
                if now >= active_calls[idx].deadline {
                    let call = active_calls.remove(idx);
                    let _ = call.reply.send(Err("plugin call timed out".to_owned()));
                } else {
                    idx += 1;
                }
            }
            PromiseState::Fulfilled => {
                let call = active_calls.remove(idx);
                let res = match context.to_js_string(snapshot.result()) {
                    Ok(js_str) => serde_json::from_str(&js_str.to_utf8_lossy())
                        .map_err(|err| format!("invalid plugin JSON result: {err}")),
                    Err(err) => Err(format_runtime_error(runtime, err)),
                };
                let _ = call.reply.send(res);
            }
            PromiseState::Rejected => {
                let call = active_calls.remove(idx);
                let reason = runtime.print_value(snapshot.result()).map_or_else(
                    |_| "rejected promise".to_owned(),
                    |raw| clean_js_error_output(&raw),
                );
                let _ = call.reply.send(Err(reason));
            }
        }
    }
}
