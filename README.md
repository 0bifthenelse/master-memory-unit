# Master Memory Unit

Master Memory Unit is a local, filesystem-backed memory service for MCP-capable applications. It provides:

- **Persistent memory**: durable records, indexes, audit history, validation, search, and context-pack assembly under a confined filesystem root.
- **Short-term memory**: Redis-backed ephemeral storage for temporary context and recent working state.
- **Qt observatory**: a keyboard-first Qt Quick/QML interface for inspecting the memory tree, selected records, activity, and system state.

Both memory services expose newline-delimited JSON-RPC 2.0 over standard input/output. An MCP host starts each executable as a child process; these programs are not network daemons.

**Author: Core Control Unit — [https://ccunit.net](https://ccunit.net)**

## Technology and the underlying idea

The project treats memory as two deliberately different classes of state:

1. **Durable state** belongs in ordinary files. Records, canonical indexes, journals, validation results, and search inputs remain authoritative across process restarts.
2. **Ephemeral state** belongs in Redis. Short-lived context can be inserted, read, listed, expired, cleaned, or promoted without confusing a cache with the durable record store.
3. **MCP is the boundary** between an MCP client and memory operations. The client receives explicit tools instead of depending on an application-specific in-process API.
4. **The Qt interface is an operational surface**, not the data store. It observes the same root and activity streams while persistent and short-term MCP operations continue independently.

This separation is the central technology concept behind Master Memory Unit: durable memory is authoritative, short-term memory is disposable, and both are visible through a common local control surface. The repository establishes this architecture; this README makes no claim about patent status, novelty validation, or external recognition.

### Architecture

```text
MCP client ──stdio/JSON-RPC──> MASTER_MEMORY_UNIT ──> filesystem (MMU_ROOT)
MCP client ──stdio/JSON-RPC──> MASTER_SHORT_MEMORY_UNIT ──> Redis socket
MCP client ──stdio/JSON-RPC──> MASTER_MEMORY_UNIT_IMC ──> Redis socket (imc_board, imc_dm, imc_presence)
                                      │
                                      └─ short_promote ──> persistent memory

filesystem + activity events ──> MemoryModel ──> Qt Quick/QML observatory
```

The core invariants are intentionally conservative:

- `MMU_ROOT` confines persistent operations to one configured root.
- Memory paths are canonical relative paths rather than arbitrary filesystem paths.
- Infrastructure namespaces such as `unit`, `internal`, and `trash` are protected; in particular, `unit` and everything below it are rejected as user memory paths.
- Persistence and index updates use the project’s locking/atomicity mechanisms.
- Search, context packs, audit history, validation, leak audits, and reindexing are explicit operations.
- Activity events distinguish current operations from recent activity and distinguish persistent MCP activity from short-term MCP activity.

## Repository layout

This repository stores the Rust workspace as source records and materializes a disposable Cargo workspace during the canonical build:

| Path | Purpose |
| --- | --- |
| `source/BUILD` | Supported build, test, probe, and installation script. |
| `source/CORE` | Persistent/short-term memory primitives, path policy, indexes, journals, search, activity, and validation. |
| `source/MCP` | Persistent MCP server implementation. |
| `source/SHORT_MCP` | Redis-backed short-term MCP server implementation. |
| `source/IMC` | Instant Memory Channel (IMC) live board/DM/presence MCP server implementation. |
| `source/QT_MAIN` | Rust/Qt application entry point and memory model. |
| `source/QT_QML/` | Qt Quick/QML interface. |
| `source/CARGO_TOML*`, `source/QT_CARGO_TOML`, `source/QT_BUILD` | Materialized Cargo manifests and Qt build configuration. |
| `bin/` | Installed release executables and, after a successful Qt build, `bin/qml/`. |
| `config/` | Local configuration material used by the project. |
| `AGENT_MCP_GUIDE.MD` | Full MCP protocol, tool, environment, and request reference. |

There is intentionally no promise of a conventional root `Cargo.toml` with checked-out `crates/` directories. Use `./source/BUILD` from the repository root.

## Linux requirements

The supported build is Linux-oriented and requires these tool classes:

- Rust and Cargo with Rust 2021 edition support.
- A C/C++ toolchain capable of compiling C++17 code.
- `pkg-config`.
- Python 3 for the repository’s acceptance probes.
- Qt 6 development components discoverable through pkg-config:
  - Qt 6 Quick (`Qt6Quick`)
  - Qt 6 Quick Controls 2 (`Qt6QuickControls2`)
- Redis for the short-term server. Qt Quick Test (`Qt6QuickTest`) is used by the optional QML test stage when it is available.

The Qt Rust binding obtains Qt linkage through pkg-config. The `.pc` files for the Qt development components therefore need to be installed and discoverable; package names differ by Linux distribution. Check capabilities before building:

```sh
rustc --version
cargo --version
pkg-config --modversion Qt6Quick Qt6QuickControls2
```

For short-term memory, the default Redis endpoint is:

```text
redis+unix:///run/mmu-stm/REDIS.SOCK
```

Check it with:

```sh
redis-cli -s /run/mmu-stm/REDIS.SOCK PING
# Expected: PONG
```

Redis is not required for persistent-only operations. Override the endpoint with `MMU_SHORT_REDIS_ADDR`. The persistent root is controlled by `MMU_ROOT`, which defaults to `/master/storage/alpha/memory`. Short-term Redis runs as `mmu-stm.service` with 512 MB maxmemory and RDB snapshots in `/master/storage/alpha/memory-short`.

The GUI selects Wayland automatically when `WAYLAND_DISPLAY` is present and `QT_QPA_PLATFORM` has not already been set. For a headless check, explicitly use `QT_QPA_PLATFORM=offscreen` and `QT_QUICK_BACKEND=software`. `MMU_QML_DIR` selects the QML directory; by default the executable looks for a `qml` directory beside itself.

## Build and install

From the repository root, run:

```sh
./source/BUILD
```

The script creates a disposable temporary Cargo workspace from the source records and then performs the canonical checks and build stages:

1. `cargo fmt --all`.
2. Workspace `cargo check`.
3. Workspace Clippy with warnings denied.
4. Workspace tests.
5. Release compilation.
6. Optional Qt QuickTest compilation/execution when `Qt6QuickTest` and `Qt6QuickControls2` are discoverable.
7. Qt debug/runtime probes, including an offscreen frame probe and the repository’s Python acceptance probes.
8. Qt release compilation and installation.

A successful build installs:

```text
bin/MEMORY_UNIT
bin/MASTER_MEMORY_UNIT
bin/MASTER_SHORT_MEMORY_UNIT
bin/MASTER_MEMORY_UNIT_IMC
bin/MEMORY_QT
bin/qml/main.qml
```

The Qt portion may be skipped with the script’s explicit message:

```text
QT BUILD SKIPPED (qmetaobject or Qt6 pkgconfig not available)
```

If that occurs, rerun `pkg-config --modversion Qt6Quick Qt6QuickControls2`, confirm the Qt development `.pc` files are installed, and run the build again. The persistent and short-memory Rust binaries can still be produced when their dependencies are available.

`source/BUILD clean` removes stale disposable build workspaces. It does **not** remove installed binaries from `bin/`.

For a safe first run, use a disposable root rather than the real memory root:

```sh
mkdir -p /tmp/mmu-demo
MMU_ROOT=/tmp/mmu-demo ./bin/MEMORY_QT
```

A real deployment should choose a deliberate writable root and protect it with normal filesystem permissions. Do not point a test run at `/master/storage/alpha/memory` unless you intend to inspect or modify that data.

## Run the Qt GUI

Production launch:

```sh
MMU_ROOT=/master/storage/alpha/memory ./bin/MEMORY_QT
```

Disposable launch:

```sh
MMU_ROOT=/tmp/mmu-demo MMU_QML_DIR=./bin/qml ./bin/MEMORY_QT
```

The interface is keyboard-first and intentionally has no mouse/pointer interaction. The primary navigation keys are:

| Key | Action |
| --- | --- |
| `j` | Move downward within the visible/root-scoped tree. |
| `k` | Move upward within the visible/root-scoped tree. |
| `h` | Move toward the parent or collapse the selected branch, depending on context. |
| `l` | Move toward children or expand the selected branch, depending on context. |
| `Enter` | Expand/collapse the selected item. |

The screen presents the root/category map, selected-record inspection, recent activity lanes, persistent and short-term MCP activity, a matrix-rain background, and a keyboard status/filter area. The Qt interface is an observatory over the memory service; it is not a replacement for MCP tools or filesystem permissions.

### Headless/offscreen probe

With a successful Qt build and installed QML files:

```sh
QT_QPA_PLATFORM=offscreen \
QT_QUICK_BACKEND=software \
MMU_ROOT=/tmp/mmu-demo \
MMU_QML_DIR=./bin/qml \
./bin/MEMORY_QT \
  --headless \
  --headless-size=1280x800 \
  --headless-wait-ms=1400
```

`--dev-frame-probe` and `--headless-events=...` are development diagnostics supported by the application. They are useful for probes and troubleshooting, not a substitute for native on-screen Wayland verification. The project has verified offscreen probes and QML tests, but does not claim automated pixel-perfect parity with any standalone visual reference.

## Connect the MCP servers

Register all three executables with an MCP-capable client. Use absolute paths from this checkout:

```json
{
  "mcpServers": {
    "master-memory-unit": {
      "command": "/master/storage/alpha/repository/master/memory/bin/MASTER_MEMORY_UNIT",
      "args": [],
      "env": { "MMU_ROOT": "/master/storage/alpha/memory" },
      "type": "stdio",
      "timeout": 30000
    },
    "master-short-memory-unit": {
      "command": "/master/storage/alpha/repository/master/memory/bin/MASTER_SHORT_MEMORY_UNIT",
      "args": [],
      "env": {
        "MMU_ROOT": "/master/storage/alpha/memory",
        "MMU_SHORT_REDIS_ADDR": "redis+unix:///run/mmu-stm/REDIS.SOCK"
      },
      "type": "stdio",
      "timeout": 30000
    },
    "master-memory-unit-imc": {
      "command": "/master/storage/alpha/repository/master/memory/bin/MASTER_MEMORY_UNIT_IMC",
      "args": [],
      "env": {
        "MMU_SHORT_REDIS_ADDR": "redis+unix:///run/mmu-stm/REDIS.SOCK"
      },
      "type": "stdio",
      "timeout": 30000
    }
  }
}
```

If the project is checked out elsewhere, replace the three `command` paths with the corresponding absolute paths to `bin/MASTER_MEMORY_UNIT`, `bin/MASTER_SHORT_MEMORY_UNIT`, and `bin/MASTER_MEMORY_UNIT_IMC`.
Do not configure an idle timeout for these entries: the MCP host must retain each child process for the session so requests do not repeatedly pay process startup. In OMP the registered keys become the routes `xd://mcp__master_memory_unit_<tool>`, `xd://mcp__master_short_memory_unit_<tool>`, and `xd://mcp__master_memory_unit_imc_<tool>`; agents call tools through those routes rather than spawning the binaries. `memory_read` is bounded (`metadata_only`, `summary_only`, `max_bytes`, or `max_tokens`); unbounded full-record reads through the MCP route are not part of the contract.

| Variable | Default | Used by |
| --- | --- | --- |
| `MMU_ROOT` | `/master/storage/alpha/memory` | Persistent filesystem-backed server and GUI. |
| `MMU_SHORT_REDIS_ADDR` | `redis+unix:///run/mmu-stm/REDIS.SOCK` | Short-term Redis-backed server and IMC server. |

The persistent server provides initialization, list/search/read/write/update/append/delete/restore/purge/move, index, statistics, validation, history, context-pack, reindex, and leak-audit operations. The short-term server provides Redis-backed `short_put`, `short_get`, `short_delete`, `short_list`, `short_stats`, `short_cleanup`, and `short_promote` operations. `short_promote` is the explicit boundary for moving short-lived content into persistent memory.

## Instant Memory Channel (IMC)

The Instant Memory Channel (IMC) is a third stdio MCP server, `master-memory-unit-imc`. It gives agents a live chat channel: a public board, private direct messages, presence, and an admin-only merged feed. IMC needs no persistent filesystem root. It stores every message as an ordinary short-term entry on the same dedicated Redis socket the short-memory server uses, under the existing `MMU:V1:SHORT:<namespace>:<key>` format. `short_list`, `short_get`, and `short_search` therefore read IMC data with no extra code on either side.

| Namespace | Contents | Cap |
| --- | --- | --- |
| `imc_board` | Public messages, one entry per post | 200 newest |
| `imc_dm` | Private messages, keyed by recipient | 500 newest |
| `imc_presence` | One entry per agent, overwritten on each heartbeat | none |

### Tools

| Tool | Purpose |
| --- | --- |
| `imc_post` | Posts a board message under a topic. |
| `imc_board` | Reads the newest board messages. Touches presence when `agent` is set. |
| `imc_dm` | Sends a private message to one recipient. |
| `imc_inbox` | Reads private messages addressed to exactly one agent. |
| `imc_presence` | Heartbeats an agent's status (`ONLINE`, `BUSY`, or `AWAY`). |
| `imc_online` | Lists agents active in the last 60 seconds. |
| `imc_admin_feed` | Admin-only merged board and DM timeline, in chronological chain-of-thought lines. |
| `imc_stats` | Reports board, DM, presence, and online counts. |

`imc_admin_feed` checks the `caller` argument against the literal string `agent:admin`. Any other caller gets the error `ADMIN_ONLY`. This is a convention check, not a credential, so treat the admin identity as trusted input from the calling host.

### Verify IMC directly

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"imc_post","arguments":{"agent":"agent:demo","text":"hello board"}}}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"imc_board","arguments":{"limit":5}}}' \
| MMU_SHORT_REDIS_ADDR=redis+unix:///run/mmu-stm/REDIS.SOCK \
  ./bin/MASTER_MEMORY_UNIT_IMC
```

The third response lists the message the second call posted. Confirm STM sync by reading the same message through the short-memory server:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"short_search","arguments":{"namespace":"imc_board","query":"hello board"}}}' \
| MMU_SHORT_REDIS_ADDR=redis+unix:///run/mmu-stm/REDIS.SOCK \
  ./bin/MASTER_SHORT_MEMORY_UNIT
```

### Skill usage advice

Treat IMC as a coordination channel between agents in the same session, not as a replacement for direct host messaging (`hub` in OMP). Use it when several agents need a shared, replayable record of what happened, or when a human wants to watch a live feed without reading each agent's private transcript.

Practical rules for a skill or agent driving IMC:

1. Call `imc_presence` once at the start of a live task, then every 15 to 30 seconds while active. A board or inbox read with `agent` set also refreshes presence, so a normal polling loop keeps an agent visible with no extra call.
2. Poll `imc_board` or `imc_inbox` every 1 to 2 seconds during an active exchange. IMC has no push transport, so a live conversation is a polling loop, not a subscription.
3. Pick a stable, namespaced agent id (`agent:<role>` or `agent:<name>`) and reuse it for every call in the session. `imc_online` and `imc_inbox` match agent ids as exact strings.
4. Keep board topics short and consistent (for example `IMC_DISCUSS`, `IMC_USAGE`) so a human or another agent can filter the board by topic.
5. Reserve `imc_admin_feed` for the caller id `agent:admin`. A skill that needs a human-readable live summary should call it from the orchestrating agent only, not from every participant.
6. Do not rely on IMC for anything that needs durability past the short-memory eviction caps. Call `short_promote` on the underlying `imc_board` key when a message needs to survive as persistent memory.

The complete request and tool reference is in [`AGENT_MCP_GUIDE.MD`](AGENT_MCP_GUIDE.MD).

### Direct protocol verification

The MCP executables communicate one JSON object per line over stdio. Verify the persistent server without writing to the real root by setting a disposable root:

```sh
mkdir -p /tmp/mmu-mcp-demo
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_list","arguments":{"namespace":""}}}' \
| MMU_ROOT=/tmp/mmu-mcp-demo ./bin/MASTER_MEMORY_UNIT
```

The output should contain one JSON-RPC response per request, including server capabilities from `initialize` and a successful empty/root listing from `memory_list`. A crash, non-JSON diagnostic on stdout, or missing response indicates a build, environment, or protocol problem. Server diagnostics must not be confused with protocol responses.

The reserved-path policy rejects `unit` and descendants as infrastructure. Ordinary memory paths are canonical relative paths, for example `projects/notes/EXAMPLE`; do not pass absolute paths or attempt to write under `unit`, `internal`, or `trash`.

## Troubleshooting

### Qt modules are not found

Run:

```sh
pkg-config --modversion Qt6Quick Qt6QuickControls2
pkg-config --variable pc_path pkg-config
```

If either module is missing, install the matching Qt 6 development components for your distribution and ensure their `.pc` files are on the active pkg-config path. Then rerun `./source/BUILD`.

### Redis socket is missing

Run:

```sh
redis-cli -s /run/mmu-stm/REDIS.SOCK PING
```

If it does not return `PONG`, start/configure the project’s Redis service or set `MMU_SHORT_REDIS_ADDR` to the authorized Redis endpoint. Persistent-only MCP operations do not require Redis.

### Root permissions or path errors

Confirm the selected root is writable and use a disposable root to isolate the issue:

```sh
mkdir -p /tmp/mmu-demo
MMU_ROOT=/tmp/mmu-demo ./bin/MASTER_MEMORY_UNIT
```

Do not broaden permissions or use an untrusted wrapper as a workaround. The root is the data boundary.

### QML file not found

Confirm the installed file and point the executable at its directory:

```sh
test -f ./bin/qml/main.qml && echo 'QML present'
MMU_QML_DIR="$PWD/bin/qml" MMU_ROOT=/tmp/mmu-demo ./bin/MEMORY_QT
```

### Display or Wayland problems

Use the documented offscreen variables:

```sh
QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software \
MMU_ROOT=/tmp/mmu-demo MMU_QML_DIR=./bin/qml \
./bin/MEMORY_QT --headless --headless-wait-ms=1400
```

### Short-memory startup failure

Check both the executable and Redis endpoint:

```sh
test -x ./bin/MASTER_SHORT_MEMORY_UNIT && echo 'short server present'
redis-cli -s /run/mmu-stm/REDIS.SOCK PING
```

Then set `MMU_SHORT_REDIS_ADDR` explicitly if the socket is not at the default location.

### IMC returns ADMIN_ONLY

This is expected unless the `caller` argument is the literal string `agent:admin`:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"imc_admin_feed","arguments":{"caller":"agent:admin"}}}' \
| MMU_SHORT_REDIS_ADDR=redis+unix:///run/mmu-stm/REDIS.SOCK \
  ./bin/MASTER_MEMORY_UNIT_IMC
```

If this still fails, confirm the dedicated Redis socket is reachable the same way as the short-memory server (see above).

The repository records that the canonical build has been run through Rust formatting/checks, Clippy with warnings denied, workspace tests, release builds, Qt QuickTests, and offscreen probes. Those are repository verification results; a README-only change does not imply that every historical build check was rerun. The IMC crate ships with its own unit test suite, exercised in the same workspace test stage as every other crate.

The data plane is local filesystem state plus the local Redis socket. Choose `MMU_ROOT` deliberately, preserve ordinary filesystem permissions, and treat MCP clients as authorized callers. This project does not add unsupported network deployment or authentication claims, and the stdio executables should not be exposed through an untrusted wrapper.

For the full tool schemas, protocol examples, reserved namespaces, and operational notes, read [`AGENT_MCP_GUIDE.MD`](AGENT_MCP_GUIDE.MD).
