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
    run_jobs_bounded, set_user_vars,
};
use crate::host::PluginHost;

const PRELUDE_JS: &str = include_str!("../prelude/dist/prelude.js");
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) enum PluginMsg {
    Call {
        method: String,
        args_json: String,
        timeout: Duration,
        reply: mpsc::Sender<Result<serde_json::Value, String>>,
    },
    SetVariables {
        vars: HashMap<String, String>,
        reply: mpsc::Sender<Result<(), String>>,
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

struct WorkerRuntime<'a> {
    runtime: &'a Runtime,
    context: &'a mut Context,
    call_fn: &'a CallableRef,
    deadline: &'a Cell<Option<Instant>>,
    default_timeout: Duration,
    pending_fetches: &'a RefCell<HashMap<u64, PromiseCapability>>,
    pending_timers: &'a RefCell<HashMap<u64, TimerEntry>>,
    active_calls: Vec<PendingCall>,
}

pub(crate) fn spawn_plugin_worker(
    source: String,
    user_vars: HashMap<String, String>,
    fetch_pool: FetchPool,
    call_timeout: Duration,
) -> Result<(PluginMeta, mpsc::Sender<PluginMsg>), String> {
    let (msg_tx, msg_rx) = mpsc::channel::<PluginMsg>();
    let (init_tx, init_rx) = mpsc::channel::<Result<PluginMeta, String>>();
    let worker_tx = msg_tx.clone();

    std::thread::Builder::new()
        .name("unimusic-js-plugin".to_owned())
        .spawn(move || {
            run_worker(
                &source,
                &user_vars,
                &fetch_pool,
                call_timeout,
                &worker_tx,
                &msg_rx,
                &init_tx,
            );
        })
        .map_err(|err| format!("spawn plugin thread: {err}"))?;

    let meta = init_rx
        .recv()
        .map_err(|_| "plugin worker terminated during initialization".to_owned())??;
    Ok((meta, msg_tx))
}

fn run_worker(
    source: &str,
    user_vars: &HashMap<String, String>,
    fetch_pool: &FetchPool,
    default_timeout: Duration,
    msg_tx: &mpsc::Sender<PluginMsg>,
    msg_rx: &mpsc::Receiver<PluginMsg>,
    init_tx: &mpsc::Sender<Result<PluginMeta, String>>,
) {
    let deadline = Rc::new(Cell::new(Some(
        Instant::now() + default_timeout.max(DEFAULT_CALL_TIMEOUT),
    )));
    let logs = Rc::new(RefCell::new(Vec::new()));
    let host = PluginHost {
        system: SystemHost::default(),
        deadline: Rc::clone(&deadline),
        logs: Rc::clone(&logs),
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
        logs: &logs,
    };
    if let Err(err) = install_host_bridge(&runtime, &context, &bridge_state) {
        deadline.set(None);
        let _ = init_tx.send(Err(format_runtime_error(&runtime, err)));
        return;
    }
    if let Err(err) = set_user_vars(&runtime, &context, user_vars) {
        deadline.set(None);
        let _ = init_tx.send(Err(format_runtime_error(&runtime, err)));
        return;
    }
    if let Err(err) = context.eval(PRELUDE_JS) {
        deadline.set(None);
        let _ = init_tx.send(Err(format!(
            "prelude init failed: {}",
            format_runtime_error(&runtime, err)
        )));
        return;
    }
    let meta = match compile_plugin(&runtime, &context, source) {
        Ok(meta) => meta,
        Err(msg) => {
            deadline.set(None);
            let _ = init_tx.send(Err(msg));
            return;
        }
    };
    deadline.set(None);

    let call_fn = match lookup_global_callable(&runtime, &context, "__unimusic_call") {
        Ok(fn_ref) => fn_ref,
        Err(msg) => {
            let _ = init_tx.send(Err(msg));
            return;
        }
    };
    if init_tx.send(Ok(meta)).is_err() {
        return;
    }

    let mut worker = WorkerRuntime {
        runtime: &runtime,
        context: &mut context,
        call_fn: &call_fn,
        deadline: &deadline,
        default_timeout,
        pending_fetches: &pending_fetches,
        pending_timers: &pending_timers,
        active_calls: Vec::new(),
    };
    while let Ok(msg) = recv_next_msg(msg_rx, &worker.active_calls) {
        if let Some(msg) = msg
            && !handle_worker_msg(&mut worker, msg)
        {
            break;
        }
        drain_settled_calls(worker.runtime, worker.context, &mut worker.active_calls);
    }
}

fn recv_next_msg(
    msg_rx: &mpsc::Receiver<PluginMsg>,
    active_calls: &[PendingCall],
) -> Result<Option<PluginMsg>, ()> {
    active_calls.iter().map(|c| c.deadline).min().map_or_else(
        || msg_rx.recv().map(Some).map_err(|_| ()),
        |soonest| {
            let wait = soonest.saturating_duration_since(Instant::now());
            match msg_rx.recv_timeout(wait) {
                Ok(msg) => Ok(Some(msg)),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => Err(()),
            }
        },
    )
}

fn handle_worker_msg(worker: &mut WorkerRuntime<'_>, msg: PluginMsg) -> bool {
    match msg {
        PluginMsg::Shutdown => return false,
        PluginMsg::SetVariables { vars, reply } => {
            let res = set_user_vars(worker.runtime, worker.context, &vars)
                .map_err(|err| format_runtime_error(worker.runtime, err));
            let _ = reply.send(res);
        }
        PluginMsg::Call {
            method,
            args_json,
            timeout,
            reply,
        } => {
            let effective_timeout = if timeout.is_zero() {
                DEFAULT_CALL_TIMEOUT
            } else {
                timeout
            };
            let call_limit = Instant::now() + effective_timeout;
            worker.deadline.set(Some(call_limit));
            let invocation = invoke_plugin_method(
                worker.runtime,
                worker.context,
                worker.call_fn,
                &method,
                &args_json,
            );
            worker.deadline.set(None);
            worker.runtime.interrupt_handle().clear();
            match invocation {
                Ok(promise) => worker.active_calls.push(PendingCall {
                    promise,
                    deadline: call_limit,
                    reply,
                }),
                Err(err) => {
                    let _ = reply.send(Err(err));
                }
            }
        }
        PluginMsg::FetchDone { req_id, json } => {
            let pending = worker.pending_fetches.borrow_mut().remove(&req_id);
            if let Some(cap) = pending {
                if let Ok(js_str) = JsString::try_from_utf8(&json) {
                    let _ = cap.resolve(worker.context, Value::String(js_str));
                } else {
                    let _ = cap.reject(worker.context, Value::Undefined);
                }
                let _ = run_jobs_bounded(worker.runtime, worker.deadline, worker.default_timeout);
            }
        }
        PluginMsg::TimerFired { timer_id, repeat } => {
            let callback = {
                let mut map = worker.pending_timers.borrow_mut();
                if repeat {
                    map.get(&timer_id).map(|entry| entry.callback.clone())
                } else {
                    map.remove(&timer_id).map(|entry| entry.callback)
                }
            };
            if let Some(cb) = callback {
                worker
                    .deadline
                    .set(Some(Instant::now() + worker.default_timeout));
                let _ = worker.context.call(&cb, Value::Undefined, &[]);
                let _ = run_jobs_bounded(worker.runtime, worker.deadline, worker.default_timeout);
                worker.deadline.set(None);
                worker.runtime.interrupt_handle().clear();
            }
        }
    }
    true
}
