use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

/// Answer of a JSON-RPC method: the result, or the error code and its text.
pub type MethodResult = Result<Value, (i64, String)>;

/// Puts the answer to one JSON-RPC line into `out`, with a line break. Leaves `out` empty for a
/// notification or an empty line. The caller keeps `out` for all answers, so its memory is used again.
pub fn answer_line(
    line: &str,
    out: &mut Vec<u8>,
    call: &mut dyn FnMut(&str, &Value) -> MethodResult,
) -> io::Result<()> {
    out.clear();
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let response = match serde_json::from_str::<Value>(trimmed) {
        Ok(request) => answer_request(&request, call),
        Err(_) => Some(
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}),
        ),
    };
    if let Some(response) = response {
        serde_json::to_writer(&mut *out, &response)?;
        out.push(b'\n');
    }
    Ok(())
}

fn answer_request(
    request: &Value,
    call: &mut dyn FnMut(&str, &Value) -> MethodResult,
) -> Option<Value> {
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let no_params = json!({});
    let answer = call(method, request.get("params").unwrap_or(&no_params));
    let mut response = json!({"jsonrpc": "2.0", "id": request.get("id")?});
    match answer {
        // `json!` would copy the whole result.
        Ok(result) => response["result"] = result,
        Err((code, message)) => response["error"] = json!({"code": code, "message": message}),
    }
    Some(response)
}

/// Serves newline-delimited JSON-RPC until the input ends.
pub fn serve_stdio(
    mut input: impl BufRead,
    mut output: impl Write,
    call: &mut dyn FnMut(&str, &Value) -> MethodResult,
) -> io::Result<()> {
    let mut line = String::new();
    let mut response = Vec::new();
    while input.read_line(&mut line)? > 0 {
        answer_line(&line, &mut response, call)?;
        if !response.is_empty() {
            output.write_all(&response)?;
            output.flush()?;
        }
        line.clear();
    }
    Ok(())
}

/// Prints `<name> <version>` and returns true when the first argument is `--version`.
pub fn print_version(name: &str, version: &str) -> bool {
    let asked = std::env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == "--version");
    if asked {
        println!("{name} {version}");
    }
    asked
}
