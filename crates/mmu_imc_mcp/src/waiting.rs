//! Serves the client over standard input and output. A dashboard call that waits runs in its own thread, so
//! the other agents of the same client get their answers meanwhile.
use mmu_core::rpc::answer_line;
use serde_json::Value;
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::dashboard::wait_time;
use crate::ImcMcpHandler;

const MAX_WAITING_CALLS: usize = 16;

/// Counts one waiting call and gives its place back at the end, also after a panic.
struct WaitingPlace(Arc<AtomicUsize>);

impl WaitingPlace {
    fn take(count: &Arc<AtomicUsize>) -> Option<Self> {
        let place = WaitingPlace(Arc::clone(count));
        (count.fetch_add(1, Ordering::SeqCst) < MAX_WAITING_CALLS).then_some(place)
    }
}

impl Drop for WaitingPlace {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn is_waiting_call(line: &str) -> bool {
    if !line.contains("wait_seconds") {
        return false;
    }
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return false;
    };
    let params = &request["params"];
    request["method"] == "tools/call"
        && params["name"] == "imc_dashboard"
        && !wait_time(&params["arguments"]).is_zero()
}

fn answer(handler: &mut ImcMcpHandler, line: &str, output: &Mutex<impl Write>) -> io::Result<()> {
    let mut response = Vec::new();
    answer_line(line, &mut response, &mut |method, params| {
        handler.handle_request(method, params)
    })?;
    if response.is_empty() {
        return Ok(());
    }
    let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
    output.write_all(&response)?;
    output.flush()
}

/// Answers each line until the input ends. Calls that still wait then end with the process.
pub(crate) fn serve(
    mut handler: ImcMcpHandler,
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
) -> io::Result<()> {
    let output = Arc::new(Mutex::new(output));
    let waiting_count = Arc::new(AtomicUsize::new(0));
    let mut line = String::new();
    while input.read_line(&mut line)? > 0 {
        let place = is_waiting_call(&line)
            .then(|| WaitingPlace::take(&waiting_count))
            .flatten();
        let is_started = place.is_some_and(|place| {
            let (line, output) = (line.clone(), Arc::clone(&output));
            let Ok(mut waiting_handler) = handler.to_waiting() else {
                return false;
            };
            std::thread::Builder::new()
                .spawn(move || {
                    let _place = place;
                    if let Err(error) = answer(&mut waiting_handler, &line, &output) {
                        eprintln!("[master-memory-unit-imc] answer not written: {error}");
                    }
                })
                .is_ok()
        });
        if !is_started {
            answer(&mut handler, &line, &output)?;
        }
        line.clear();
    }
    Ok(())
}
