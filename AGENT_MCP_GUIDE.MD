# AGENT MCP INTEGRATION GUIDE

This guide documents how coding agents connect to and use the memory MCP servers.

## MCP SERVERS

### master-memory-unit

Authoritative persistent long-term memory stored beneath `/master/storage/alpha/memory`.

- **Executable:** `/master/storage/alpha/repository/master/memory/bin/MASTER_MEMORY_UNIT`
- **Protocol:** Newline-delimited JSON-RPC 2.0 over stdio
- **Memory root:** `/master/storage/alpha/memory`
- **Reserved (inaccessible):** the `unit` namespace

### master-short-memory-unit

Redis-backed short-term memory and reusable context cache.

- **Executable:** `/master/storage/alpha/repository/master/memory/bin/MASTER_SHORT_MEMORY_UNIT`
- **Protocol:** Newline-delimited JSON-RPC 2.0 over stdio
- **Redis endpoint:** `redis+unix:///run/mmu-stm/REDIS.SOCK`
- **Redis limits:** 512 MB maxmemory, allkeys-lru eviction, RDB snapshots in `/master/storage/alpha/memory-short`

## AGENT CONFIGURATION

Register both servers in your MCP configuration:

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
    }
  }
}
```

In OMP these registrations expose the routes `xd://mcp__master_memory_unit_<tool>` and `xd://mcp__master_short_memory_unit_<tool>`. Do not configure an idle timeout: the MCP host keeps each child process alive for the session, so requests do not repeatedly pay process startup. Agents use these routes as the integration surface; piping the binaries over stdio directly is a low-level protocol diagnostic, not the agent path. `memory_read` must be bounded (`metadata_only`, `summary_only`, `max_bytes`, or `max_tokens`).

### Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| `MMU_ROOT` | `/master/storage/alpha/memory` | Persistent memory root |
| `MMU_SHORT_REDIS_ADDR` | `redis+unix:///run/mmu-stm/REDIS.SOCK` | Redis address for short-term memory |

## VERIFYING THE SERVERS

Check each server is running:

```bash
echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' | /master/storage/alpha/repository/master/memory/bin/MASTER_MEMORY_UNIT
# Expected: {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"master-memory-unit","version":"0.1.0"}}}
```

Check Redis availability:

```bash
redis-cli -s /run/mmu-stm/REDIS.SOCK PING
# Expected: PONG
```

## HARD RULE: RESERVED DIRECTORY

The `unit` namespace under the memory root is reserved. It is NEVER accessible through memory operations.

- `unit` is rejected with RESERVED_PATH error
- Any path beneath `unit/` is rejected with RESERVED_PATH error
- Paths like `unit/source/CORE` are rejected
- Symlinks resolving into `<root>/unit` are rejected
- `unit_backup` IS valid (not the same directory)

**Valid memory path examples:**
- `blockchain/security/audit/REENTRANCY`
- `blockchain/security/audit`
- `maint/idxtest`
- `internal/search`
- `internal/journal`

**Invalid reserved path examples:**
- `unit`
- `unit/source/CORE`
- `unit/bin/MASTER_MEMORY_UNIT`
- `unit/config/REDIS_CONF`

## MASTER-MEMORY-UNIT TOOLS

### memory_initialize

Returns server info and memory root.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_initialize","arguments":{}}}
```

### memory_list

List children of a namespace.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_list","arguments":{"namespace":""}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_list","arguments":{"namespace":"blockchain"}}}
```

### memory_search

Ranked lexical search over memory content. Returns summaries and snippets.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"reentrancy","max_results":5}}}
```

Parameters: `query` (required), `tag_filter` (optional), `max_results` (default 10), `cursor` (default 0)

### memory_read

Read a specific memory record. Supports metadata-only and summary-only modes.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_read","arguments":{"path":"blockchain/security/audit/REENTRANCY","metadata_only":false}}}
```

Parameters: `path` (required), `metadata_only` (bool), `summary_only` (bool), `max_bytes` (int), `max_tokens` (int), `cursor` (int)

### memory_write

Create a new memory record.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_write","arguments":{"path":"blockchain/security/audit/REENTRANCY","summary":"Reentrancy vulnerability analysis","tags":["security","solidity"],"content":"The reentrancy attack exploits the order of operations...","agent":"agent:my_agent_id"}}}
```

Parameters: `path` (required), `summary` (required), `content` (required), `agent` (required), `tags` (optional array)

### memory_append

Append content to an existing record under optimistic concurrency.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_append","arguments":{"path":"blockchain/security/audit/REENTRANCY","expected_revision":1,"text":"Additional findings...","agent":"agent:my_agent_id"}}}
```

### memory_update

Replace content of an existing record.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_update","arguments":{"path":"blockchain/security/audit/REENTRANCY","expected_revision":2,"content":"Updated content...","agent":"agent:my_agent_id"}}}
```

### memory_delete

Move a record to trash (reversible).

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_delete","arguments":{"path":"blockchain/security/audit/REENTRANCY"}}}
```

### memory_restore

Restore a trashed record.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_restore","arguments":{"path":"blockchain/security/audit/REENTRANCY"}}}
```

### memory_purge

Permanently delete a trashed record (requires confirm=true).

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_purge","arguments":{"trashed_path":"trash/blockchain/security/audit/REENTRANCY","confirm":true}}}
```

### memory_move

Move a record between namespaces.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_move","arguments":{"from_path":"a/OLD_RECORD","to_path":"b/NEW_RECORD"}}}
```

### memory_stats

Get memory statistics for a namespace.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_stats","arguments":{"namespace":""}}}
```

### memory_validate

Validate a namespace's records and INDEX files.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_validate","arguments":{"namespace":"blockchain"}}}
```

### memory_history

Get audit history for a path.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_history","arguments":{"path":"blockchain/security/audit/REENTRANCY"}}}
```

### memory_context_pack

Build a minimal context pack for a query.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_context_pack","arguments":{"query":"reentrancy","max_tokens":500,"max_results":5}}}
```

### memory_reindex

Rebuild INDEX aggregates and search index.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_reindex","arguments":{"namespace":""}}}
```

### memory_leak_audit

Scan for memory-bearing files outside the confinement root.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_leak_audit","arguments":{}}}
```

## MASTER-SHORT-MEMORY-UNIT TOOLS

### short_put

Store a short-term cache entry.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"short_put","arguments":{"namespace":"context","key":"recent_search","content":"cached result","ttl_seconds":3600}}}
```

### short_get

Retrieve a short-term entry.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"short_get","arguments":{"namespace":"context","key":"recent_search"}}}
```

### short_delete

Delete a short-term entry.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"short_delete","arguments":{"namespace":"context","key":"recent_search"}}}
```

### short_list

List entries in a short-term namespace.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"short_list","arguments":{"namespace":"context"}}}
```

### short_stats

Get short-term memory statistics (Redis availability, usage, hit rate).

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"short_stats","arguments":{}}}
```

### short_cleanup

Clean up expired or oldest entries.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"short_cleanup","arguments":{"namespace_pattern":"session_steps","keep_count":400}}}
```

### short_promote

Promote a short-term entry to persistent memory.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"short_promote","arguments":{"namespace":"context","key":"important_note","persistent_path":"projects/notes/IMPORTANT_NOTE","summary":"ONE-LINE ASCII SUMMARY","tags":["UPPER_TAG"]}}}
```

## COMPLETE WORKFLOW EXAMPLES

### Persistent Memory Workflow

```bash
# 1. Connect and verify
echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT

# 2. List valid namespaces
echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_list","arguments":{"namespace":""}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT

# 3. Search before writing (avoids duplicates)
echo '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"my topic","max_results":5}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT

# 4. Write a memory
echo '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_write","arguments":{"path":"my_namespace/MY_TOPIC","summary":"Notes about my topic","content":"Important information about the topic...","agent":"agent:explorer"}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT

# 5. Search for the new memory
echo '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"my topic","max_results":5}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT

# 6. Retrieve it
echo '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"memory_read","arguments":{"path":"my_namespace/MY_TOPIC"}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT

# 7. Update it
echo '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"memory_update","arguments":{"path":"my_namespace/MY_TOPIC","expected_revision":1,"content":"Updated important information...","agent":"agent:explorer"}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT

# 8. Delete it (trash)
echo '{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"memory_delete","arguments":{"path":"my_namespace/MY_TOPIC"}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT
```

### Short Memory Workflow

```bash
# 1. Connect to short-memory server
echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' | /master/memory/unit/bin/MASTER_SHORT_MEMORY_UNIT

# 2. Store a cached entry
echo '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"short_put","arguments":{"namespace":"session","key":"current_context","content":"{\"task\":\"analysis\",\"target\":\"contract\"}","ttl_seconds":300}}}' | /master/memory/unit/bin/MASTER_SHORT_MEMORY_UNIT

# 3. Retrieve it
echo '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"short_get","arguments":{"namespace":"session","key":"current_context"}}}' | /master/memory/unit/bin/MASTER_SHORT_MEMORY_UNIT

# 4. Check stats
echo '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"short_stats","arguments":{}}}' | /master/memory/unit/bin/MASTER_SHORT_MEMORY_UNIT
```

## TOKEN EFFICIENCY GUIDELINES

1. **Search before read:** Use `memory_search` with targeted queries instead of listing all namespaces
2. **Metadata mode:** Use `memory_read` with `metadata_only: true` when you only need timestamps and hashes
3. **Bounded reads:** Use `max_bytes` or `max_tokens` parameters to limit response size
4. **Context packs:** Use `memory_context_pack` for multi-record tasks with strict token budgets
5. **Deduplication:** Check content hashes to avoid re-storing identical information
6. **Cache reuse:** Use `short_get` with namespace `pack` to reuse previously built context packs
7. **Cite sources:** Include the `path`, `revision`, and `content_sha256` when citing memory

## ERROR HANDLING

| Error Pattern | Meaning | Agent Action |
|--------------|---------|-------------|
| `RESERVED_PATH: ...` | Target is under /master/memory/unit | Do not retry with this path |
| `record not found: ...` | Memory does not exist at that path | Verify path or create it |
| `revision conflict: expected N, current ...` | Concurrent modification | Re-read, re-merge, retry with current revision |
| `record already exists at ...` | Cannot create duplicate | Use memory_update with expected revision |
| Connection refused | Server not running | Start the server |
| Redis connection error | Short-memory unavailable | Check Redis socket and server |

## STOPPING AND RESTARTING

Stop via SIGTERM (Ctrl+C) or SIGINT. Both servers handle graceful shutdown.

```bash
pkill -f MASTER_MEMORY_UNIT
pkill -f MASTER_SHORT_MEMORY_UNIT
```

Restart by launching the binary again. Short-term memory is lost on restart
(no Redis disk persistence). Persistent memory survives.

## SMOKE TEST

Run quick connectivity and basic operation check:

```bash
# Test master-memory-unit basic operation
echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_initialize","arguments":{}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT | grep -q "authoritative"

# Test that unit dir is rejected
RESULT=$(echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_list","arguments":{"namespace":"unit"}}}' | /master/memory/unit/bin/MASTER_MEMORY_UNIT)
echo "$RESULT" | grep -q "RESERVED" && echo "PASS: unit directory correctly rejected"

# Test short-memory server
echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' | /master/memory/unit/bin/MASTER_SHORT_MEMORY_UNIT | grep -q "short-memory-unit"
```
