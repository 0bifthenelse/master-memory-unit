use super::*;
use crate::json;

fn call(handler: &mut ShortMcpHandler, name: &str, args: Value) -> Value {
    let request = json!({"name": name, "arguments": args});
    let result = handler.handle_request("tools/call", &request).unwrap();
    let text = result["content"][0]["text"].as_str().unwrap().to_string();
    if result["isError"] == true {
        panic!("tool {name} failed: {text}");
    }
    serde_json::from_str(&text).unwrap()
}

fn call_err(handler: &mut ShortMcpHandler, name: &str, args: Value) -> String {
    let request = json!({"name": name, "arguments": args});
    let result = handler.handle_request("tools/call", &request).unwrap();
    assert_eq!(result["isError"], true);
    result["content"][0]["text"].as_str().unwrap().to_string()
}

#[test]
fn lock_tools_take_refuse_renew_and_release() {
    let (mut handler, _server, _memory_root) = temp_handler();

    let taken = call(
        &mut handler,
        "short_lock",
        json!({"resource": "file/a", "agent": "agent:a", "ttl_seconds": 10, "note": "editing"}),
    );
    assert_eq!(taken["acquired"], true);
    assert_eq!(taken["holder"], "agent:a");
    assert_eq!(taken["note"], "editing");
    assert_eq!(taken["expires_in_seconds"], 10);

    let refused = call(
        &mut handler,
        "short_lock",
        json!({"resource": "file/a", "agent": "agent:b", "ttl_seconds": 10, "note": "try"}),
    );
    assert_eq!(refused["acquired"], false);
    assert_eq!(refused["holder"], "agent:a");
    assert_eq!(refused["note"], "editing");
    assert!(refused["expires_in_seconds"].as_i64().unwrap() > 0);

    let renewed = call(
        &mut handler,
        "short_lock",
        json!({"resource": "file/a", "agent": "agent:a", "note": "still editing"}),
    );
    assert_eq!(renewed["acquired"], true);
    assert_eq!(renewed["note"], "still editing");
    assert_eq!(renewed["expires_in_seconds"], 900);

    let wrong = call(
        &mut handler,
        "short_unlock",
        json!({"resource": "file/a", "agent": "agent:b"}),
    );
    assert_eq!(wrong["released"], false);

    let released = call(
        &mut handler,
        "short_unlock",
        json!({"resource": "file/a", "agent": "agent:a"}),
    );
    assert_eq!(released["released"], true);

    let free = call(
        &mut handler,
        "short_lock",
        json!({"resource": "file/a", "agent": "agent:b", "ttl_seconds": 1}),
    );
    assert_eq!(free["acquired"], true);
    assert_eq!(free["expires_in_seconds"], 1);

    std::thread::sleep(std::time::Duration::from_millis(1200));
    let after_expiry = call(
        &mut handler,
        "short_lock",
        json!({"resource": "file/a", "agent": "agent:a", "ttl_seconds": 10}),
    );
    assert_eq!(after_expiry["acquired"], true);
    assert_eq!(after_expiry["holder"], "agent:a");
}

#[test]
fn lock_tool_refuses_ttl_outside_the_range() {
    let (mut handler, _server, _memory_root) = temp_handler();
    for ttl in [json!(0), json!(3601), json!(-1), json!("ten")] {
        let error = call_err(
            &mut handler,
            "short_lock",
            json!({"resource": "file/a", "agent": "agent:a", "ttl_seconds": ttl}),
        );
        assert!(error.starts_with("INVALID_LOCK: "), "{error}");
    }
}
