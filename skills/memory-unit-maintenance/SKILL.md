---
name: memory-unit-maintenance
description: "Use to build, change, extend, fork, clean or release the master memory unit repository, or to create and repair its memory folder /master/memory: Rust workspace, folder owner and permissions, MCP servers, installer, release archives, file naming rule, git-ignored build files, commits per milestone, upgrade loop."
---

# Memory unit maintenance

For everyone who works on this repository or a fork of it. Host names, private paths and personal rules never go in this file. They belong in `.omp/skills/memory-unit-local/SKILL.md`, which git ignores. When that file exists, read it too: it wins for this checkout.

## Map
| Path | Role |
|---|---|
| `crates/mmu_core` | Records, paths, locks, search index, graph, Redis client, answers, JSON-RPC loop. No tool names here |
| `crates/mmu_mcp` | `master-memory-unit`: lasting memory in files below `MMU_ROOT` |
| `crates/mmu_short_mcp` | `master-short-memory-unit`: short memory in a private Redis |
| `crates/mmu_imc_mcp` | `master-memory-unit-imc`: dashboard, notes and messages for agents, same Redis |
| `crates/mmu_bin` | `memory-unit`: terminal view, graph and commands |
| `mmu_core/src/persistent/` | `editing.rs` changes one record, `change_log.rs` tells other processes, `owner.rs` finds killed writers |
| `mmu_core/src/search/` | `cache.rs` keeps the index fresh, `query.rs` finds words and phrases, `synonyms.rs` other names, `typos.rs` typing errors |
| `mmu_core/src/graph/` | `ties.rs` finds names, `picture.rs` draws, `list.rs` writes for agents |
| `crates/<server>/src/text_layouts.rs` | Fields of the short text answers |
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
- After a restore of the memory folder from a backup: run `memory_reindex` and restart the servers.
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
   - Reads use `SearchCache::fresh`. Writes use `edit_record` or `create_record`. Nothing else touches files.
   - A row in `text_layouts.rs`. Without it, the tool answers in JSON everywhere.
   - Errors start with a fixed word: `INVALID_SINCE: use YYYY-MM-DD or RFC 3339`.
   - A case in `scripts/check_servers.py`, a line in `docs/mcp-guide.md`, and in the usage skill when agents should call it.
4. **New server.** A crate that calls `mmu_core::rpc::serve_stdio`.

## Rules that protect data
- Servers of different versions run at the same time. Record files, `SEARCH_INDEX`, `SEARCH_CHANGE`, lock files and Redis keys change only with a migration, a higher minor version and the owner's approval.
- Clients parse the answers. Remove a field only after a search in the known clients, and with a higher minor version.
- A write goes: dirty token, record, generation, entry in `SEARCH_CHANGE`, token removed. Files are replaced by rename, never edited in place.
- `internal/search/SEARCH_CHANGE` grows by appending. One entry moves the index by one generation. A missing or damaged entry makes the next search read all records, so a doubt is always a gap, never a guess.
- When two writers overlap, a change is logged only if its writer holds the lock of each visible path it changes (`held`), for less than 150 s. Pass `None` without that lock.
- Versions before 0.4 wrote an `INDEX` file in each folder. They can still exist: every walk skips that name, and `memory_reindex` deletes them. After a rollback to such a version, run its `memory_reindex`.
- Never read records or wait for tokens while you hold the generation lock.
- Locks and tokens hold the `OWNER` line of their process. `internal/RECOVERY` lets one process at a time remove a dead lock. It is never deleted.
- Derived files (`SEARCH_INDEX`, `SEARCH_CHANGE`) have no fsync: they can be built again. Records, the generation and the journal have it.
- A message mark never goes down, and message readers list keys with `KEYS`, not `SCAN`: a scan can miss a message that the mark then hides.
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
4. On a network folder each file costs a round trip (26 ms on sshfs): read many files with `map_parallel`, and compare with `--records 200 --memory-in <network folder>`.
5. `python3 scripts/check_servers.py --bin target/x86_64-unknown-linux-musl/release`: real programs, empty store, private Redis. `--baseline` takes a folder with older programs: copy `master-memory-unit` and `master-memory-unit-imc` of the last release into it before you build.
6. `scripts/package.sh` writes `dist/*.tar.gz` for machines without Rust. Unpack, `./install.sh`. `--rollback` goes back one version.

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
| 2026-12-30 | 0.4.0 | 5.7 MB | 52 ms | 0.6 ms | 5436 bytes |
| 2026-12-30 | 0.3.0 | 5.8 MB | 51 ms | 0.5 ms | 5436 bytes |
| 2026-12-30 | 0.2.0 | 5.6 MB | 53 ms | 0.4 ms | 5436 bytes |
| 2026-12-30 | 0.1.1 | 5.7 MB | 66 ms | 0.5 ms | 9653 bytes |
| 2026-12-30 | before 0.1.1, earlier run | 17.7 MB | 275 ms | 0.9 ms | |

| Version | Written per update | Update | Search after a foreign write | List of 55 records |
|---|---:|---:|---:|---:|
| 0.4.0 | 4 KB | 2 ms | 1.6 ms | 0.9 ms |
| 0.3.0 | 12 KB | 4 ms | 1.1 ms | 1.2 ms |
| 0.2.0 | 738 KB | 8 ms | 48 ms | 4.1 ms |

On sshfs with 200 records (`--records 200 --memory-in`), one run each:

| Version | Search without a saved index | Update | Search after a foreign write | List of 20 records |
|---|---:|---:|---:|---:|
| 0.4.0 | 2.6 s | 1.6 s | 160 ms | 56 ms |
| 0.3.0 | 12.8 s | 3.0 s | 240 ms | 110 ms |

On a local disk, reading all records in parallel is slower than one after the other: 120 ms against 92 ms for 550 records.

The terminal view at rest: 5 ms of processor time in 20 s, and no output.
Times move by half when the machine is busy: compare both versions in turns, never one after the other.

Tool descriptions of 0.4.0: 8207, 3030 and 3321 bytes (lasting, short, IMC). 0.3.0: 8064, 3030 and 3321. 0.2.0: 7257, 3034 and 1827.

## Backlog
- Journal: no size limit, and `memory_history` reads the whole file.
- `memory_list` spends most of its 1.2 ms for 55 records on building JSON values. `json!` copies each value it gets: move large ones in.
- `memory_graph` compares all records again for each call. Keep the ties in `SearchCache` when a store has more than 3000 records.
- Prebuilt archives for aarch64.
