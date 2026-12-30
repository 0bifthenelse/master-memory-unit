use crate::prompt_exec::execute_command;
use crate::prompt_grammar::{parse_prompt_line, PromptCommand};
use mmu_core::graph::picture::{draw_graph, Glyphs};
use mmu_core::graph::{build_graph, Scope};
use mmu_core::{canonical_case, memory_root, MemoryStore, PathPolicy, SearchCache};
use std::io::{BufRead, IsTerminal, Write};

// ── Main TUI loop ────────────────────────────────────────────────────────

pub(crate) fn open_store_or_exit() -> MemoryStore {
    let root = memory_root();
    match MemoryStore::open(&root) {
        Ok(store) => store,
        Err(e) => {
            eprintln!(
                "error: cannot open the memory folder {}: {e}",
                root.display()
            );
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

const GRAPH_USAGE: &str =
    "usage: memory-unit graph [--ascii] [--width N] [PATH | FOLDER | WORDS...]";
const MAX_GRAPH_RECORDS: usize = 40;

/// True when the first set locale variable names UTF-8.
fn is_utf8_locale() -> bool {
    let mut values = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .filter(|value| !value.is_empty());
    values.next().is_some_and(|value| {
        let value = value.to_ascii_lowercase();
        value.contains("utf-8") || value.contains("utf8")
    })
}

/// Prints the graph of the store, a record, a folder or a query.
pub(crate) fn run_graph(args: &[String]) -> Result<(), String> {
    let mut is_ascii = !(std::io::stdout().is_terminal() && is_utf8_locale());
    let mut width = crossterm::terminal::size().map_or(80, |(columns, _)| columns as usize);
    if !std::io::stdout().is_terminal() {
        width = 80;
    }
    let mut words: Vec<&str> = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ascii" => is_ascii = true,
            "--width" => {
                let value = args.next().and_then(|value| value.parse().ok());
                width = value.ok_or(GRAPH_USAGE)?;
            }
            option if option.starts_with("--") => return Err(GRAPH_USAGE.to_string()),
            word => words.push(word),
        }
    }

    let store = open_store_or_exit();
    let mut search = SearchCache::default();
    let (index, _, _) = search.fresh(&store, &PathPolicy::new(store.root()))?;
    let query = words.join(" ");
    let (record, folder) = (canonical_case(&query, true), canonical_case(&query, false));
    let folder = folder.trim_matches('/');
    let is_one_word = words.len() == 1;
    let scope = if query.trim().is_empty() {
        Scope::Store
    } else if is_one_word && index.exact_path(&record).is_some() {
        Scope::Record(&record)
    } else if is_one_word && index.records().any(|meta| meta.is_below(Some(folder))) {
        Scope::Folder(folder)
    } else {
        Scope::Query {
            words: &query,
            folder: None,
        }
    };
    let graph = build_graph(index, scope, MAX_GRAPH_RECORDS);
    let glyphs = if is_ascii {
        Glyphs::ASCII
    } else {
        Glyphs::LINES
    };
    println!("{}", draw_graph(&graph, width, glyphs)?.to_text());
    Ok(())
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
