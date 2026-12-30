use super::*;
use mmu_core::{short_key, ShortEntry, ShortEntryType, ShortMemoryClient};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct TestRedis {
    child: Option<Child>,
    dir: PathBuf,
    config_path: PathBuf,
    socket_path: PathBuf,
    pub addr: String,
}

impl TestRedis {
    fn start() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "mmu_imc_mcp_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let socket_path = dir.join("REDIS.SOCK");
        let config_path = dir.join("redis.conf");
        {
            let mut file = std::fs::File::create(&config_path).unwrap();
            writeln!(
                    file,
                    "port 0\nunixsocket {}\ndir {}\nmaxmemory 8gb\nmaxmemory-policy allkeys-lru\nappendonly no\nsave \"\"\nprotected-mode no\ndaemonize no\ndatabases 1\n",
                    socket_path.display(),
                    dir.display()
                )
                .unwrap();
        }

        let mut redis = TestRedis {
            child: None,
            addr: format!("redis+unix://{}", socket_path.display()),
            dir,
            config_path,
            socket_path,
        };
        redis.restart();
        redis
    }

    fn restart(&mut self) {
        self.stop();
        let child = Command::new("redis-server")
            .arg(&self.config_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("redis-server must be installed to run imc_mcp live tests");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if UnixStream::connect(&self.socket_path).is_ok() {
                break;
            }
            if Instant::now() > deadline {
                panic!(
                    "redis-server did not become ready on socket {}",
                    self.socket_path.display()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.child = Some(child);
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for TestRedis {
    fn drop(&mut self) {
        self.stop();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn temp_handler() -> (ImcMcpHandler, TestRedis) {
    let server = TestRedis::start();
    let handler = ImcMcpHandler::new(&server.addr).unwrap();
    (handler, server)
}

fn call(handler: &mut ImcMcpHandler, name: &str, args: Value) -> Value {
    let request = json!({"name": name, "arguments": args});
    let result = handler.handle_request("tools/call", &request).unwrap();
    let text = result["content"][0]["text"].as_str().unwrap().to_string();
    if result["isError"] == true {
        panic!("tool {name} failed: {text}");
    }
    serde_json::from_str(&text).unwrap()
}

fn call_err(handler: &mut ImcMcpHandler, name: &str, args: Value) -> String {
    let request = json!({"name": name, "arguments": args});
    let result = handler.handle_request("tools/call", &request).unwrap();
    assert_eq!(result["isError"], true);
    result["content"][0]["text"].as_str().unwrap().to_string()
}

#[test]
fn tools_list_includes_exactly_the_ten_imc_names() {
    let (mut handler, _server) = temp_handler();
    let result = handler.handle_request("tools/list", &json!({})).unwrap();
    let names: Vec<String> = result["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for expected in [
        "imc_post",
        "imc_board",
        "imc_dm",
        "imc_inbox",
        "imc_presence",
        "imc_online",
        "imc_admin_feed",
        "imc_stats",
        "imc_dashboard",
        "imc_note",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "missing tool {expected}"
        );
    }
    assert_eq!(names.len(), 10);
}

#[test]
fn board_post_then_board_read_contains_it() {
    let (mut handler, _server) = temp_handler();
    let post = call(
        &mut handler,
        "imc_post",
        json!({"agent": "agent:test", "text": "hello board", "topic": "T1"}),
    );
    let message_id = post["message_id"].as_str().unwrap();

    let board = call(&mut handler, "imc_board", json!({"limit": 5}));
    let ids: Vec<&str> = board["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&message_id));
}

#[test]
fn dm_send_then_recipient_inbox_contains_it_and_third_party_is_empty() {
    let (mut handler, _server) = temp_handler();
    call(
        &mut handler,
        "imc_dm",
        json!({"from": "agent:alice", "to": "agent:bob", "text": "hi bob"}),
    );

    let bob_inbox = call(&mut handler, "imc_inbox", json!({"agent": "agent:bob"}));
    assert_eq!(bob_inbox["count"], 1);
    assert_eq!(bob_inbox["messages"][0]["text"], "hi bob");

    let eve_inbox = call(&mut handler, "imc_inbox", json!({"agent": "agent:eve"}));
    assert_eq!(eve_inbox["count"], 0);
}

#[test]
fn inbox_pattern_matches_glob_characters_literally() {
    let (mut handler, _server) = temp_handler();
    call(
        &mut handler,
        "imc_dm",
        json!({"from": "agent:alice", "to": "agent:*?", "text": "literal target"}),
    );
    call(
        &mut handler,
        "imc_dm",
        json!({"from": "agent:alice", "to": "agent:ax", "text": "other target"}),
    );

    let glob_inbox = call(&mut handler, "imc_inbox", json!({"agent": "agent:*?"}));
    assert_eq!(glob_inbox["count"], 1);
    assert_eq!(glob_inbox["messages"][0]["text"], "literal target");

    let other_inbox = call(&mut handler, "imc_inbox", json!({"agent": "agent:ax"}));
    assert_eq!(other_inbox["count"], 1);
    assert_eq!(other_inbox["messages"][0]["text"], "other target");
}

#[test]
fn handler_answers_list_and_recovers_across_redis_restart() {
    let (mut handler, mut server) = temp_handler();
    call(
        &mut handler,
        "imc_presence",
        json!({"agent": "agent:test", "status": "ONLINE"}),
    );

    server.stop();
    let init = handler.handle_request("initialize", &json!({})).unwrap();
    assert_eq!(init["protocolVersion"], PROTOCOL_VERSION);
    let listed = handler.handle_request("tools/list", &json!({})).unwrap();
    assert_eq!(listed["tools"].as_array().unwrap().len(), 10);

    let error = call_err(
        &mut handler,
        "imc_presence",
        json!({"agent": "agent:test", "status": "ONLINE"}),
    );
    assert!(error.starts_with("SHORT_MEMORY_UNAVAILABLE: "), "{error}");

    server.restart();
    call(
        &mut handler,
        "imc_presence",
        json!({"agent": "agent:test", "status": "ONLINE"}),
    );
}

#[test]
fn stm_visibility_scan_finds_posted_board_key() {
    let (mut handler, server) = temp_handler();
    let post = call(
        &mut handler,
        "imc_post",
        json!({"agent": "agent:test", "text": "visible via stm"}),
    );
    let message_id = post["message_id"].as_str().unwrap().to_string();
    let expected_key = short_key(BOARD_NAMESPACE, &message_id);

    let mut redis = ShortMemoryClient::new(&server.addr).unwrap();
    let entry = redis.get(&expected_key).unwrap();
    assert!(
        entry.is_some(),
        "expected {expected_key} to be a plain STM entry"
    );
}

#[test]
fn empty_text_rejected() {
    let (mut handler, _server) = temp_handler();
    let error = call_err(
        &mut handler,
        "imc_post",
        json!({"agent": "agent:test", "text": "   "}),
    );
    assert_eq!(error, "EMPTY_TEXT");
}

#[test]
fn overlong_text_rejected() {
    let (mut handler, _server) = temp_handler();
    let long_text = "x".repeat(2001);
    let error = call_err(
        &mut handler,
        "imc_post",
        json!({"agent": "agent:test", "text": long_text}),
    );
    assert_eq!(error, "TEXT_TOO_LONG");
}

#[test]
fn presence_then_online_contains_agent_and_excludes_stale() {
    let (mut handler, _server) = temp_handler();
    call(
        &mut handler,
        "imc_presence",
        json!({"agent": "agent:fresh", "status": "ONLINE"}),
    );

    let stale_content = json!({
        "v": 1, "agent": "agent:stale", "status": "ONLINE",
        "ts": "2000-01-01T00:00:00Z",
    })
    .to_string();
    let stale_entry = ShortEntry::new(
        ShortEntryType::Short,
        "agent_stale".to_string(),
        "agent:stale".to_string(),
        stale_content,
    );
    handler
        .redis
        .put(&short_key(PRESENCE_NAMESPACE, "agent_stale"), &stale_entry)
        .unwrap();

    let online = call(&mut handler, "imc_online", json!({}));
    let agents: Vec<&str> = online["online"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["agent"].as_str().unwrap())
        .collect();
    assert!(agents.contains(&"agent:fresh"));
    assert!(!agents.contains(&"agent:stale"));
}

#[test]
fn non_admin_feed_rejected_admin_feed_contains_board_text() {
    let (mut handler, _server) = temp_handler();
    call(
        &mut handler,
        "imc_post",
        json!({"agent": "agent:test", "text": "ADMIN_FEED_MARKER_XYZ"}),
    );

    let error = call_err(
        &mut handler,
        "imc_admin_feed",
        json!({"caller": "agent:test"}),
    );
    assert_eq!(error, "ADMIN_ONLY");

    let feed = call(
        &mut handler,
        "imc_admin_feed",
        json!({"caller": "agent:admin"}),
    );
    let lines: Vec<&str> = feed["cot_lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(lines.iter().any(|l| l.contains("ADMIN_FEED_MARKER_XYZ")));
}

#[test]
fn board_read_with_agent_touches_presence_so_online_sees_reader() {
    let (mut handler, _server) = temp_handler();
    call(
        &mut handler,
        "imc_board",
        json!({"agent": "agent:reader", "limit": 1}),
    );

    let online = call(&mut handler, "imc_online", json!({}));
    let agents: Vec<&str> = online["online"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["agent"].as_str().unwrap())
        .collect();
    assert!(agents.contains(&"agent:reader"));
}

fn dashboard(handler: &mut ImcMcpHandler, agent: &str, limit: usize) -> Value {
    call(
        handler,
        "imc_dashboard",
        json!({"agent": agent, "room": "shop", "limit": limit}),
    )
}

fn texts(view: &Value) -> Vec<String> {
    let messages = view["messages"].as_array().unwrap();
    let text = |message: &Value| message["text"].as_str().unwrap().to_string();
    messages.iter().map(text).collect()
}

#[test]
fn a_dashboard_shows_each_message_of_others_once_and_in_order() {
    let (mut handler, _server) = temp_handler();
    assert_eq!(dashboard(&mut handler, "reader", 2)["unread"], 0);
    for number in 1..=3 {
        let text = format!("m{number}");
        let post = json!({"agent": "writer", "room": "project/Shop", "text": text});
        call(&mut handler, "imc_post", post);
    }
    let own = json!({"agent": "reader", "room": "shop", "text": "own"});
    call(&mut handler, "imc_post", own);
    let private = json!({"from": "writer", "to": "reader", "text": "private"});
    call(&mut handler, "imc_dm", private);

    let first = dashboard(&mut handler, "reader", 3);
    assert_eq!((&first["unread"], &first["more"]), (&json!(4), &json!(1)));
    assert_eq!(texts(&first), ["m1", "m2", "m3"]);
    assert_eq!(texts(&dashboard(&mut handler, "reader", 3)), ["private"]);
    let last = dashboard(&mut handler, "reader", 3);
    assert_eq!((&last["unread"], last.get("more")), (&json!(0), None));
    assert_eq!(last["agents"][0]["agent"], "reader");
}

#[test]
fn a_taken_note_is_free_again_when_its_agent_leaves() {
    let (mut handler, _server) = temp_handler();
    dashboard(&mut handler, "ann", 5);
    dashboard(&mut handler, "ben", 5);
    let opened = call(
        &mut handler,
        "imc_note",
        json!({"agent": "ann", "text": "check the totals"}),
    );
    assert_eq!(
        (&opened["id"], &opened["room"]),
        (&json!("n1"), &json!("shop"))
    );
    let take = |agent: &str| json!({"agent": agent, "id": "n1", "state": "doing"});
    assert_eq!(call(&mut handler, "imc_note", take("ann"))["by"], "ann");
    let refusal = call_err(&mut handler, "imc_note", take("ben"));
    assert_eq!(refusal, "NOTE_TAKEN: ann works on n1");

    let left = json!({"agent": "ann", "status": "LEFT"});
    assert_eq!(call(&mut handler, "imc_dashboard", left)["status"], "LEFT");
    assert_eq!(call(&mut handler, "imc_note", take("ben"))["by"], "ben");
    let done = json!({"agent": "ben", "id": "n1", "state": "done"});
    call(&mut handler, "imc_note", done);
    let view = dashboard(&mut handler, "ben", 5);
    assert_eq!(
        (&view["done_notes"], &view["notes"]),
        (&json!(1), &json!([]))
    );
}
