mod activity;
mod commands;
mod layout;
mod map;
mod panels;
mod prompt_exec;
mod prompt_grammar;
mod render;
mod terminal;
mod text;
mod tui;
mod tui_state;
mod watcher;

use commands::{
    open_store_or_exit, run_ask, run_graph, run_harden_permissions, run_leak_audit, run_prompt_loop,
};
use std::io;
use terminal::run_tui;

// ── Legacy entry point ──────────────────────────────────────────────────

fn main() {
    if mmu_core::rpc::print_version("memory-unit", env!("CARGO_PKG_VERSION")) {
        return;
    }

    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.first().map(String::as_str) == Some("ask") {
        let query = args[1..].join(" ");
        if query.trim().is_empty() {
            eprintln!("usage: memory-unit ask \"<query>\"");
            std::process::exit(1);
        }
        run_ask(&query);
        return;
    }

    if args.first().map(String::as_str) == Some("prompt") {
        let store = open_store_or_exit();
        let stdin = io::stdin();
        let stdout = io::stdout();
        run_prompt_loop(&store, stdin.lock(), stdout.lock());
        return;
    }

    if args.first().map(String::as_str) == Some("graph") {
        if let Err(message) = run_graph(&args[1..]) {
            eprintln!("error: {message}");
            std::process::exit(1);
        }
        return;
    }

    if args.first().map(String::as_str) == Some("audit") {
        run_leak_audit();
        return;
    }

    if args.first().map(String::as_str) == Some("harden") {
        run_harden_permissions();
        return;
    }

    if let Err(e) = run_tui() {
        eprintln!("error: TUI failed: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests;
