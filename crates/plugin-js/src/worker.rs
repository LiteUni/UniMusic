use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plugin_http::FetchPool;
use plugin_types::PluginMeta;
use quickjs_oxide::engine::api::core::{
    CallableRef, Context, JsString, PromiseCapability, Runtime, Value,
};
use quickjs_oxide_host::SystemHost;

use crate::bridge::{BridgeState, TimerEntry, install_host_bridge};
use crate::error::format_runtime_error;
use crate::eval::{
    PendingCall, compile_plugin, drain_settled_calls, invoke_plugin_method, lookup_global_callable,
    run_jobs_bounded, set_plugin_variables, unload_plugin,
};
use crate::host::PluginHost;

const PRELUDE_JS: &str = include_str!("../prelude/dist/prelude.js");
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
// Automatic GC only runs on heap growth, so an idle host would keep its peak arenas
const IDLE_GC_DELAY: Duration = Duration::from_secs(5);

pub(crate) enum HostMsg {
    Load {
        id: u32,
        source: String,
        user_vars_json: String,
        reply: mpsc::Sender<Result<PluginMeta, String>>,
    },
    Unload {
        id: u32,
    },
    SetVariables {
        id: u32,
        user_vars_json: String,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Call {
        id: u32,
        method: String,
        args_json: String,
        timeout: Duration,
        reply: mpsc::Sender<Result<serde_json::Value, String>>,
    },
    FetchDone {
        req_id: u64,
        json: String,
    },
    TimerFired {
        timer_id: u64,
        repeat: bool,
    },
    Shutdown,
}

struct HostCallables {
    compile: CallableRef,
    call: CallableRef,
    set_vars: CallableRef,
    unload: CallableRef,
}

struct HostRuntime<'a> {
    runtime: &'a Runtime,
    context: &'a mut Context,
    callables: &'a HostCallables,
    deadline: &'a Cell<Option<Instant>>,
    default_timeout: Duration,
    pending_fetches: &'a RefCell<HashMap<u64, PromiseCapability>>,
    pending_timers: &'a RefCell<HashMap<u64, TimerEntry>>,
    active_calls: Vec<PendingCall>,
    gc_due: Option<Instant>,
}

pub(crate) fn spawn_host(fetch_pool: FetchPool, call_timeout: Duration) -> mpsc::Sender<HostMsg> {
    let (msg_tx, msg_rx) = mpsc::channel::<HostMsg>();
    let worker_tx = msg_tx.clone();

    std::thread::Builder::new()
        .name("unimusic-js-host".to_owned())
        .spawn(move || {
            run_host(&fetch_pool, call_timeout, &worker_tx, &msg_rx);
        })
        .expect("spawn JS plugin host");

    msg_tx
}

fn eval_prelude(
    runtime: &Runtime,
    context: &Context,
    bridge_state: &BridgeState<'_>,
) -> Result<(), String> {
    install_host_bridge(runtime, context, bridge_state)
        .map_err(|err| format_runtime_error(runtime, err))?;
    context.eval(PRELUDE_JS).map_err(|err| {
        format!(
            "prelude init failed: {}",
            format_runtime_error(runtime, err)
        )
    })?;
    Ok(())
}

fn init_host_runtime(
    runtime: &Runtime,
    context: &Context,
    bridge_state: &BridgeState<'_>,
    deadline: &Cell<Option<Instant>>,
    default_timeout: Duration,
) -> Result<HostCallables, String> {
    deadline.set(Some(
        Instant::now() + default_timeout.max(DEFAULT_CALL_TIMEOUT),
    ));
    let eval_res = eval_prelude(runtime, context, bridge_state);
    deadline.set(None);
    runtime.interrupt_handle().clear();
    eval_res?;

    Ok(HostCallables {
        compile: lookup_global_callable(runtime, context, "__unimusic_compile")?,
        call: lookup_global_callable(runtime, context, "__unimusic_call")?,
        set_vars: lookup_global_callable(runtime, context, "__unimusic_set_variables")?,
        unload: lookup_global_callable(runtime, context, "__unimusic_unload")?,
    })
}

fn run_host(
    fetch_pool: &FetchPool,
    default_timeout: Duration,
    msg_tx: &mpsc::Sender<HostMsg>,
    msg_rx: &mpsc::Receiver<HostMsg>,
) {
    let deadline = Rc::new(Cell::new(None));
    let host = PluginHost {
        system: SystemHost::default(),
        deadline: Rc::clone(&deadline),
    };
    let runtime = Runtime::new_with_host_services(host);
    let mut context = runtime.context();
    let pending_fetches: Rc<RefCell<HashMap<u64, PromiseCapability>>> = Rc::default();
    let pending_timers: Rc<RefCell<HashMap<u64, TimerEntry>>> = Rc::default();
    let next_id: Rc<Cell<u64>> = Rc::new(Cell::new(1));

    let bridge_state = BridgeState {
        fetch_pool,
        msg_tx,
        pending_fetches: &pending_fetches,
        pending_timers: &pending_timers,
        next_id: &next_id,
    };
    let callables = match init_host_runtime(
        &runtime,
        &context,
        &bridge_state,
        &deadline,
        default_timeout,
    ) {
        Ok(callables) => callables,
        Err(init_err) => {
            while let Ok(msg) = msg_rx.recv() {
                match msg {
                    HostMsg::Load { reply, .. } => {
                        let _ = reply.send(Err(init_err.clone()));
                    }
                    HostMsg::Shutdown => break,
                    _ => {}
                }
            }
            return;
        }
    };

    let mut state = HostRuntime {
        runtime: &runtime,
        context: &mut context,
        callables: &callables,
        deadline: &deadline,
        default_timeout,
        pending_fetches: &pending_fetches,
        pending_timers: &pending_timers,
        active_calls: Vec::new(),
        gc_due: None,
    };
    loop {
        let wake_at = if state.active_calls.is_empty() {
            state.gc_due
        } else {
            state.active_calls.iter().map(|c| c.deadline).min()
        };
        let Ok(msg) = recv_next_msg(msg_rx, wake_at) else {
            break;
        };
        if let Some(msg) = msg {
            if !handle_host_msg(&mut state, msg) {
                break;
            }
            state.gc_due = Some(Instant::now() + IDLE_GC_DELAY);
        }
        drain_settled_calls(state.runtime, state.context, &mut state.active_calls);
        if state.active_calls.is_empty() && state.gc_due.is_some_and(|due| Instant::now() >= due) {
            let _ = state.runtime.run_gc();
            state.gc_due = None;
        }
    }
}

fn recv_next_msg(
    msg_rx: &mpsc::Receiver<HostMsg>,
    wake_at: Option<Instant>,
) -> Result<Option<HostMsg>, ()> {
    wake_at.map_or_else(
        || msg_rx.recv().map(Some).map_err(|_| ()),
        |due| {
            let wait = due.saturating_duration_since(Instant::now());
            match msg_rx.recv_timeout(wait) {
                Ok(msg) => Ok(Some(msg)),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(()),
            }
        },
    )
}

fn handle_host_msg(host: &mut HostRuntime<'_>, msg: HostMsg) -> bool {
    match msg {
        HostMsg::Shutdown => return false,
        HostMsg::Load {
            id,
            source,
            user_vars_json,
            reply,
        } => {
            host.deadline.set(Some(
                Instant::now() + host.default_timeout.max(DEFAULT_CALL_TIMEOUT),
            ));
            let res = compile_plugin(
                host.runtime,
                host.context,
                &host.callables.compile,
                id,
                &source,
                &user_vars_json,
            );
            host.deadline.set(None);
            host.runtime.interrupt_handle().clear();
            let _ = reply.send(res);
        }
        HostMsg::Unload { id } => {
            unload_plugin(host.context, &host.callables.unload, id);
        }
        HostMsg::SetVariables {
            id,
            user_vars_json,
            reply,
        } => {
            let res = set_plugin_variables(
                host.runtime,
                host.context,
                &host.callables.set_vars,
                id,
                &user_vars_json,
            );
            let _ = reply.send(res);
        }
        HostMsg::Call {
            id,
            method,
            args_json,
            timeout,
            reply,
        } => handle_call(host, id, &method, &args_json, timeout, reply),
        HostMsg::FetchDone { req_id, json } => {
            let pending = host.pending_fetches.borrow_mut().remove(&req_id);
            if let Some(cap) = pending {
                if let Ok(js_str) = JsString::try_from_utf8(&json) {
                    let _ = cap.resolve(host.context, Value::String(js_str));
                } else {
                    let _ = cap.reject(host.context, Value::Undefined);
                }
                let _ = run_jobs_bounded(host.runtime, host.deadline, host.default_timeout);
            }
        }
        HostMsg::TimerFired { timer_id, repeat } => handle_timer_fired(host, timer_id, repeat),
    }
    true
}

fn handle_call(
    host: &mut HostRuntime<'_>,
    id: u32,
    method: &str,
    args_json: &str,
    timeout: Duration,
    reply: mpsc::Sender<Result<serde_json::Value, String>>,
) {
    let effective_timeout = if timeout.is_zero() {
        DEFAULT_CALL_TIMEOUT
    } else {
        timeout
    };
    let call_limit = Instant::now() + effective_timeout;
    host.deadline.set(Some(call_limit));
    let invocation = invoke_plugin_method(
        host.runtime,
        host.context,
        &host.callables.call,
        id,
        method,
        args_json,
    );
    host.deadline.set(None);
    host.runtime.interrupt_handle().clear();
    match invocation {
        Ok(promise) => host.active_calls.push(PendingCall {
            promise,
            deadline: call_limit,
            reply,
        }),
        Err(err) => {
            let _ = reply.send(Err(err));
        }
    }
}

fn handle_timer_fired(host: &HostRuntime<'_>, timer_id: u64, repeat: bool) {
    let callback = {
        let mut map = host.pending_timers.borrow_mut();
        if repeat {
            map.get(&timer_id).map(|entry| entry.callback.clone())
        } else {
            map.remove(&timer_id).map(|entry| entry.callback)
        }
    };
    if let Some(cb) = callback {
        host.deadline
            .set(Some(Instant::now() + host.default_timeout));
        let _ = host.context.call(&cb, Value::Undefined, &[]);
        let _ = run_jobs_bounded(host.runtime, host.deadline, host.default_timeout);
        host.deadline.set(None);
        host.runtime.interrupt_handle().clear();
    }
}
