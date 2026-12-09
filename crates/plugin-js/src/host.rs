use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use quickjs_oxide::engine::api::core::{Host, Stream};
use quickjs_oxide_host::SystemHost;

pub(crate) struct PluginHost {
    pub(crate) system: SystemHost,
    pub(crate) deadline: Rc<Cell<Option<Instant>>>,
    pub(crate) logs: Rc<RefCell<Vec<String>>>,
}

impl Host for PluginHost {
    fn write(&mut self, _stream: Stream, text: &[u8]) {
        let line = String::from_utf8_lossy(text).trim_end().to_owned();
        if !line.is_empty() {
            let mut list = self.logs.borrow_mut();
            if list.len() >= 128 {
                list.remove(0);
            }
            list.push(line);
        }
    }

    fn now_ms(&mut self) -> f64 {
        self.system.now_ms()
    }

    fn local_tz_offset_minutes(&mut self, utc_ms: f64) -> i32 {
        self.system.local_tz_offset_minutes(utc_ms)
    }

    fn random_seed(&mut self) -> u64 {
        self.system.random_seed()
    }

    fn interrupt(&mut self) -> bool {
        self.deadline
            .get()
            .is_some_and(|limit| Instant::now() >= limit)
    }
}
