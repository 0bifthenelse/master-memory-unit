use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

/// Answer of a JSON-RPC method: the result, or the error code and its text.
pub type MethodResult = Result<Value, (i64, String)>;

/// One JSON-RPC line in, one line out. `None` for a notification or an empty line.
pub fn answer_line(
    line: &str,
    call: &mut dyn FnMut(&str, &Value) -> MethodResult,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let request: Value = match serde_json::from_str(trimmed) {
        Ok(request) => request,
        Err(_) => {
            return Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}})
                    .to_string(),
            )
        }
    };
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let no_params = json!({});
    let answer = call(method, request.get("params").unwrap_or(&no_params));
    let id = request.get("id")?;
    let response = match answer {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    };
    Some(response.to_string())
}

/// Serves newline-delimited JSON-RPC until the input ends.
pub fn serve_stdio(
    mut input: impl BufRead,
    mut output: impl Write,
    call: &mut dyn FnMut(&str, &Value) -> MethodResult,
) -> io::Result<()> {
    let mut line = String::new();
    while input.read_line(&mut line)? > 0 {
        if let Some(mut response) = answer_line(&line, call) {
            response.push('\n');
            output.write_all(response.as_bytes())?;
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
