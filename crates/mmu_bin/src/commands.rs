use crate::prompt_exec::execute_command;
use crate::prompt_grammar::{parse_prompt_line, PromptCommand};
use mmu_core::{MemoryStore, DEFAULT_MEMORY_ROOT};
use std::env;
use std::io::{BufRead, Write};

// ── Main TUI loop ────────────────────────────────────────────────────────

pub(crate) fn memory_root() -> String {
    env::var("MMU_ROOT").unwrap_or_else(|_| DEFAULT_MEMORY_ROOT.to_string())
}

pub(crate) fn open_store_or_exit() -> MemoryStore {
    let root = memory_root();
    match MemoryStore::open(&root) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("error: cannot open the memory folder {root}: {e}");
            std::process::exit(1);
        }
    }
}

pub(crate) fn run_leak_audit() {
    let store = open_store_or_exit();
    let hits = mmu_core::scan_default_risk_dirs(store.root());
    if hits.is_empty() {
        println!(
            "leak audit: no memory-bearing files found outside {}",
            store.root().display()
        );
        return;
    }
    println!(
        "leak audit: {} memory-bearing file(s) found outside {}",
        hits.len(),
        store.root().display()
    );
    for hit in &hits {
        println!("  {} (marker: {})", hit.path.display(), hit.marker);
    }
    std::process::exit(1);
}

pub(crate) fn run_harden_permissions() {
    let store = open_store_or_exit();
    match store.harden_all_permissions() {
        Ok((dirs_fixed, files_fixed)) => {
            println!(
                "permission harden: fixed {dirs_fixed} directory(ies) and {files_fixed} file(s) under {}",
                store.root().display()
            );
        }
        Err(e) => {
            eprintln!("error: permission harden failed: {e}");
            std::process::exit(1);
        }
    }
}

pub(crate) fn run_ask(query: &str) {
    let store = open_store_or_exit();
    let command = parse_prompt_line(query);
    let response = execute_command(&command, &store);
    print!("{}", response.render_text());
}

pub(crate) fn run_prompt_loop<R: BufRead, W: Write>(
    store: &MemoryStore,
    mut input: R,
    mut output: W,
) {
    loop {
        let _ = write!(output, "mmu> ");
        let _ = output.flush();

        let mut line = String::new();
        let bytes_read = match input.read_line(&mut line) {
            Ok(n) => n,
            Err(_) => break,
        };
        if bytes_read == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }

        let command = parse_prompt_line(&line);
        if command == PromptCommand::Exit {
            break;
        }
        let response = execute_command(&command, store);
        let _ = write!(output, "{}", response.render_text());
    }
}
