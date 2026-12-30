---
name: memory-unit-maintenance
description: "Use to build, change, extend, fork or clean the master memory unit repository, or to create and repair its memory folder /master/memory: Rust workspace, MCP servers, folder owner and permissions, file naming rule, checks."
---

# Memory unit maintenance

For everyone who works on this repository or a fork of it. Host names, private paths and personal rules never go in this file. They belong in `.omp/skills/memory-unit-local/SKILL.md`, which git ignores. When that file exists, read it too: it wins for this checkout.

## Map
| Path | Role |
|---|---|
| `crates/mmu_core` | Records, paths, locks, search index, Redis client, JSON-RPC loop. No tool names here |
| `crates/mmu_mcp` | `master-memory-unit`: lasting memory in files below the memory folder |
| `crates/mmu_short_mcp` | `master-short-memory-unit`: short memory in a private Redis |
| `crates/mmu_imc_mcp` | `master-memory-unit-imc`: messages between agents, same Redis |
| `crates/mmu_bin` | `memory-unit`: terminal view and commands |
| `docs/mcp-guide.md` | How a client connects, and each tool |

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

## Rules
- Record files, `INDEX`, `SEARCH_INDEX`, lock files and Redis keys change only with a migration and the owner's approval.
- Each path passes `confine_to_root`. `unit`, `internal` and `trash` are reserved.
- Redis is a private instance on a Unix socket, without a network port. The service manager starts it, a server never does.
- Names are lowercase with a real extension. Exceptions: `Cargo.toml`, `Cargo.lock`, `README.md`, `SKILL.md`.
- A Rust file has 600 lines at most and one subject.
- Never commit programs, memory records, Redis dumps, client settings, tokens, host names or home paths.

## Check
1. `scripts/check-layout.sh` before each commit: names, size, and committed files that git ignores.
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`. The tests of the two Redis servers need `redis-server`.
