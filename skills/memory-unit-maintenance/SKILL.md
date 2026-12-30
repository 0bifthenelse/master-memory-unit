---
name: memory-unit-maintenance
description: "Use to build, change, extend, fork, clean or release the master memory unit repository, or to create and repair its memory folder /master/memory: Rust workspace, folder owner and permissions, MCP servers, installer, release archives, file naming rule, git-ignored build files, commits per milestone, upgrade loop."
---

# Memory unit maintenance

For everyone who works on this repository or a fork of it. Host names, private paths and personal rules never go in this file. They belong in `.omp/skills/memory-unit-local/SKILL.md`, which git ignores. When that file exists, read it too: it wins for this checkout.

## Map
| Path | Role |
|---|---|
| `crates/mmu_core` | Records, paths, locks, search index, Redis client, JSON-RPC loop. No tool names here |
| `crates/mmu_mcp` | `master-memory-unit`: lasting memory in files below `MMU_ROOT` |
| `crates/mmu_short_mcp` | `master-short-memory-unit`: short memory in a private Redis |
| `crates/mmu_imc_mcp` | `master-memory-unit-imc`: messages between agents, same Redis |
| `crates/mmu_bin` | `memory-unit`: terminal view and commands |
| `docs/mcp-guide.md` | How a client connects, and each tool |
| `config/`, `install.sh`, `scripts/` | Redis settings, user installer, checks and archive |
| `skills/master-memory-unit/` | Skill for agents that use the memory. Edit it here, never the installed copy |
| `skills/memory-unit-maintenance/` | This skill |

## Memory folder
Default: `/master/memory`, the constant `DEFAULT_MEMORY_ROOT` in `crates/mmu_core/src/paths.rs`. `MMU_ROOT` replaces it.

`/` belongs to root, so a program that runs as a normal user cannot create the folder. Create it once, with the local user as owner:

```sh
sudo install -d -m 700 -o "$(id -un)" -g "$(id -gn)" /master/memory
stat -c '%U %a' /master/memory   # your user name and 700
```

- A missing `/master` stays with root, mode 755. Only `memory` goes to the user. The command is safe to repeat: it sets owner and mode of that one folder and keeps the content.
- One user owns the memory. Start every server, client and `memory-unit` as that user, never with `sudo`: files that root writes lock the user out.
- The programs set 700 on the memory folder and on record folders, and 600 on files (`persistent/files.rs`). Some folders below `internal/` follow the umask: the 700 of the memory folder protects them, so never widen it.
- Files with a wrong owner after a run as root: stop the servers, then `sudo chown -R "$(id -un):$(id -gn)" /master/memory`.
- No `sudo` on the machine: set `MMU_ROOT="$HOME/.local/share/master-memory"`. Set it in the `env` of each server in the MCP client too, because a client may not read the shell settings.
- `error: cannot open the memory folder <path>: ... Permission denied` means that this step is missing.
- Tests and trials use `MMU_ROOT=$(mktemp -d)`, never the real folder.
- A new default changes four places together: the constant, `README.md`, `docs/mcp-guide.md` and this section.

## Start a fork
1. Fork, clone, then `git remote add upstream https://github.com/0bifthenelse/master-memory-unit`.
2. Tools: stable Rust, Python 3, and `redis-server` for the short memory tests (Valkey works when it provides that name).
3. `cargo test --workspace`, `cargo build --release`, `./install.sh`.
4. Try changes on an empty store only: `MMU_ROOT=$(mktemp -d) target/release/master-memory-unit`. Never on a real one.
5. To install beside the original, rename it everywhere: `git grep -n -e master-memory -e master-short-memory -e memory-unit` lists the program names, server names, data folder, service and skill.
6. Licence: Apache 2.0. Keep `license.txt` and `notice.txt`, add your own line to `notice.txt`, and mark the files you changed (section 4).
7. Updates: `git fetch upstream && git merge upstream/master`. Code in your own files merges without conflicts, so add files before you edit shared ones.

## Build on top
Choose the first one that is enough:
1. **Client.** Start a server and speak newline-delimited JSON-RPC, see `docs/mcp-guide.md`. Any language, no fork.
2. **Library.** `mmu_core = { git = "<repository>", rev = "<commit>" }`. Pin the commit: before 1.0 any release may change a signature.
3. **New tool.** One file per subject:
   - `crates/<server>/src/<subject>.rs` with `tool_<name>(&mut self, args: &Value) -> Result<Value, String>`.
   - Its description in `tool_defs.rs`, one line in the dispatch of `main.rs`.
   - Reads use `SearchCache::fresh`. Writes use `MemoryStore`, then `after_mutation`. Nothing else touches files.
   - Errors start with a fixed word: `INVALID_SINCE: use YYYY-MM-DD or RFC 3339`.
   - A case in `scripts/check_servers.py`, a line in `docs/mcp-guide.md`, and in the usage skill when agents should call it.
4. **New server.** A crate that calls `mmu_core::rpc::serve_stdio`.

## Rules that protect data
- Servers of different versions run at the same time. Record files, `INDEX`, `SEARCH_INDEX`, lock files and Redis keys change only with a migration, a higher minor version and the owner's approval.
- Clients parse the answers. Remove a field only after a search in the known clients, and with a higher minor version.
- A write goes: dirty token, record, generation, token removed. Files are replaced by rename, never edited in place.
- Each path passes `confine_to_root`. `unit`, `internal` and `trash` are reserved.
- Record text never appears in logs or outside the memory root.
- Redis: private instance, Unix socket only. A server never starts it.
- `panic` stays `unwind`: locks are released in `Drop`.

## Keep the tree clean
| Ignored | What it is |
|---|---|
| `/target/`, `/dist/` | Build output and archives |
| `__pycache__/`, `*.py[cod]` | Python caches |
| `/.omp/`, `/install.local.sh` | Private agent files and private install steps |

- Look first, then delete: `git clean -ndX target dist scripts`, then `git clean -fdX target dist scripts`. Always name the folders: a bare `git clean -fdX` also deletes your private files.
- Never commit programs, archives, memory records, Redis dumps, client settings, tokens, host names or home paths.
- A new generated file gets its `.gitignore` line in the commit that adds its generator.
- Names are lowercase with a real extension. Exceptions, because tools need them: `Cargo.toml`, `Cargo.lock`, `README.md`, `SKILL.md`.
- A Rust file has 600 lines at most and one subject, named with the word someone would search for.
- `scripts/check-layout.sh` checks names, size and committed files that should be ignored. Run it before each commit.

## Check and release
1. `cargo clippy --workspace --all-targets -- -D warnings`, then the tests of the changed crate.
2. Version: root `Cargo.toml` only. Patch for a fix or tool, minor for a format, a removed tool or a removed answer field. `Cargo.lock` changes with it.
3. Static build for every distribution: `rustup target add x86_64-unknown-linux-musl`, `cargo build --release --locked --target x86_64-unknown-linux-musl`.
4. `python3 scripts/check_servers.py --bin target/x86_64-unknown-linux-musl/release`: real programs, empty store, private Redis.
5. `scripts/package.sh` writes `dist/*.tar.gz` for machines without Rust. Unpack, `./install.sh`. `--rollback` goes back one version.

## Git: one milestone, one commit, one push
A milestone is one finished subject that builds, passes its checks and can be reverted alone.
1. Clean the tree and read the whole diff.
2. Propose to the repository owner: the files, the full message, the branch. Wait for a yes. No answer means no commit and no push.
3. Commit, push, and confirm that the remote has the commit.
4. Never push a failed check, never force, never rewrite pushed history.

```text
fix: reconnect after a Redis restart, 0.1.2

Servers kept a dead connection, so each short memory call failed.

- Connect again once when the connection is closed
- Name the socket in the error message

Checked: clippy, tests of mmu_core, check_servers.py with a Redis restart.
```
Subject: type (`feat`, `fix`, `perf`, `refactor`, `docs`, `chore`), imperative, 72 characters at most, version. Body: why, what changes for the user, what was checked.

## Upgrade loop, at the end of every task
1. Compare `check_servers.py` with Numbers. Explain a value that got more than 10 percent worse.
2. Correct every line of this file, the README and the usage skill that the change made wrong. A wrong line is a bug.
3. Once per release: `cargo update`, `cargo tree -d`, then all checks.
4. Remove finished backlog lines. Add what you noticed, with the file and the measured cost.
5. Name the best next backlog item in one sentence. Do not start it unasked.

## Numbers
From `check_servers.py` with 550 records, median of 3 runs, static build, 2 cores of an Intel Xeon (Skylake). Copy the programs to a local disk first: from a network folder the first search takes twice as long, and a comparison with `--baseline` misleads.

| Date | Version | Peak memory | First search | Warm search | Context pack |
|---|---|---:|---:|---:|---:|
| 2026-12-30 | 0.2.0 | 5.6 MB | 53 ms | 0.4 ms | 5436 bytes |
| 2026-12-30 | 0.1.1 | 5.7 MB | 66 ms | 0.5 ms | 9653 bytes |
| 2026-12-30 | before 0.1.1, earlier run | 17.7 MB | 275 ms | 0.9 ms | |

Tool descriptions of 0.2.0: 7257, 3034 and 1827 bytes (lasting, short, IMC).

## Backlog
- Journal: no size limit, and `memory_history` reads the whole file.
- Snapshot: written completely for each change. Try an appended change log.
- A killed writer blocks searches for up to 5 minutes. Store the process id in locks and tokens.
- `short_get` rewrites the whole entry to store the access time.
- `memory_reindex` skips `project/internal`: `maintenance.rs` takes every folder with a child `internal` for a store.
- Prebuilt archives for aarch64.
