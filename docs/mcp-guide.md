# Tool guide

This guide explains how an MCP client connects to the three servers, and lists each tool.

## Servers

| Command | Job | Storage |
|---|---|---|
| `master-memory-unit` | Facts and tasks that last | Text files below `$MMU_ROOT` |
| `master-short-memory-unit` | Notes for the current work | A private Redis on a Unix socket |
| `master-memory-unit-imc` | Messages between agents | The same Redis |

Each server is a child process of the client. It reads one JSON-RPC 2.0 request per line on standard input, and writes one answer per line on standard output. Diagnostics go to standard error. No server opens a network port.

## Connect a client

First, [create the memory folder](../README.md#create-the-memory-folder). Then use the full paths of the programs:

```json
{
  "mcpServers": {
    "master-memory-unit": {
      "type": "stdio",
      "command": "/home/you/.local/bin/master-memory-unit",
      "args": [],
      "timeout": 30000,
      "env": {"MMU_ROOT": "/master/memory"}
    },
    "master-short-memory-unit": {
      "type": "stdio",
      "command": "/home/you/.local/bin/master-short-memory-unit",
      "args": [],
      "timeout": 30000,
      "env": {
        "MMU_ROOT": "/master/memory",
        "MMU_SHORT_REDIS_ADDR": "redis+unix:///run/user/1000/master-memory/redis.sock"
      }
    },
    "master-memory-unit-imc": {
      "type": "stdio",
      "command": "/home/you/.local/bin/master-memory-unit-imc",
      "args": [],
      "timeout": 30000,
      "env": {"MMU_SHORT_REDIS_ADDR": "redis+unix:///run/user/1000/master-memory/redis.sock"}
    }
  }
}
```

Do not configure an idle timeout. The client keeps each server for the full session, so that a request does not wait for a new process.

| Variable | Meaning |
|---|---|
| `MMU_ROOT` | Folder of the lasting memory. Default: `/master/memory` |
| `MMU_SHORT_REDIS_ADDR` | Address of the private Redis: `redis+unix://` and the full path of the socket. Default: `$XDG_RUNTIME_DIR/master-memory/redis.sock` |
| `MMU_ANSWER` | `text`: answers are short text for agents. Without it, answers are JSON for programs |
| `MMU_TOOLS` | `daily`: `tools/list` leaves out the maintenance tools. Calls to them still work |

With `MMU_ANSWER=text`, a list is a table with tabs, a record starts with `## <path> r<revision>`, and times have whole seconds. An empty result is `(none)`. Errors are the same in both forms. An update looks like this:

```text
updated project/shop/CART_TOTAL r5 token_estimate=119
```

## Paths

A path is relative to the memory root: `project/shop/DEPLOY`. Folders are lowercase, record names are uppercase and singular, and there is no extension. The server accepts any case, and `-` for `_`. It returns the stored path. When a name is wrong, the error contains `suggested_path`.

The first folder cannot be `unit`, `internal` or `trash`. A call with `unit` fails with `RESERVED_PATH`. A folder such as `unit_backup` is permitted.

A folder below the memory root can be the root of a different store. A search skips the records of that store. To search them, start a server with that folder as `MMU_ROOT`.

## Tools for lasting memory

Arguments with `?` are optional.

| Tool | Arguments | What it does |
|---|---|---|
| `memory_initialize` | none | Returns the memory root and the features of the server |
| `memory_list` | `namespace` | Lists the direct children of a folder |
| `memory_get_index` | `namespace` | Same as `memory_list` |
| `memory_search` | `query`, `tag_filter?`, `namespace_filter?`, `include_content?`, `max_results?` = 10, `cursor?` | Finds records by words in path, summary, tags and text, and returns the matching lines |
| `memory_context_pack` | `query`, `tag_filter?`, `namespace_filter?`, `max_tokens?` = 2000, `max_results?` = 8 | Returns the best records for a query, inside a token budget |
| `memory_read` | `path` or `paths`, `metadata_only?`, `summary_only?`, `max_bytes?`, `max_tokens?`, `cursor?`, `expected_revision?` | Reads one record, or up to 20 with `paths` |
| `memory_write` | `path`, `summary`, `content`, `agent`, `tags?`, `type?`, `status?`, `date?` | Creates a record of 500 tokens at most |
| `memory_update` | `path`, `expected_revision`, `agent`, `content?`, `old_text?`, `new_text?`, `summary?`, `tags?`, `type?`, `status?`, `date?` | Changes a record |
| `memory_append` | `path`, `expected_revision`, `text`, `agent` | Adds text to a record |
| `memory_move` | `from_path`, `to_path` | Moves a record |
| `memory_delete` | `path` | Moves a record to the trash |
| `memory_restore` | `path` | Returns a record from the trash |
| `memory_purge` | `trashed_path`, `confirm` | Deletes a record in the trash permanently |
| `memory_prune_empty` | `namespace?`, `confirm` | Removes empty folders |
| `memory_validate` | `namespace` | Reports wrong names and damaged records |
| `memory_normalize` | `action`, `namespaces?`, `expected_manifest_sha256?`, `transaction_id?`, `agent?` | Corrects dashes and names in old records, with a way back |
| `memory_reindex` | `namespace` | Builds the search index again from the record files, and deletes the `INDEX` files of versions before 0.4 |
| `memory_stats` | `namespace?` | Counts records, bytes and tokens |
| `memory_history` | `path`, `max_results?` = 50 | Lists the newest changes of a record, oldest first |
| `memory_leak_audit` | `scan_dirs?`, `max_depth?` | Searches for record files outside the memory root |
| `memory_task_cleanup` | `dry_run?` | Moves expired tasks to the trash |
| `memory_changes` | `since`, `namespace_filter?`, `max_results?` = 50 | Lists records written since a date, newest first |
| `memory_agenda` | `namespace_filter?`, `days?` = 14 | Lists open tasks that are overdue or due in the next days |
| `memory_duplicates` | `namespace_filter?`, `threshold?` = 0.8, `max_results?` = 20 | Finds records that share most of their words |
| `memory_graph` | `query?`, `path?`, `namespace_filter?`, `picture?`, `width?` = 80, `max_results?` = 24 | Shows how records are tied |

`memory_update` changes only what the call names. `content` replaces the text. `old_text` with `new_text` replaces one passage, which must occur exactly once. An empty `new_text` deletes it. `status` alone closes a task.

A search ignores case and accents. Singular, plural and the start of a word match. A rare word has more weight than a frequent word. Words in quotes, such as `"connection refused"`, must occur in a row: records without them are no hits.

When no record has a word of 5 letters or more, the search uses the nearest word that exists, and `corrected` names it. The first letter must be right, and words with digits are never corrected.

Records below `knowledge/synonym` hold other names, one group per line: `k8s = kubernetes = kube`. A name can have several words. A search for one name finds the others too. These records are not hits themselves, unless `namespace_filter` names that folder.

An answer contains `next_cursor` and `truncated: true` only when more hits or more text exist.

With `paths`, `memory_read` returns `records` in the order of the call, and `failed` for each name that it cannot read. `max_tokens` is then the limit for all texts together. `cursor`, `max_bytes` and `expected_revision` work only with `path`.

In a context pack, the first two records are complete when the budget permits it. The other records show only their matching lines. A chunk with missing lines contains `partial: true`. To get the full text, call `memory_read` with its path.

A task is a record with `type: "task"`, `status` (`open`, `done` or `cancelled`) and `date` (`YYYY-MM-DD`). The server moves a closed task to the trash 7 days after its last change. It moves an open task 14 days after its date.

For `memory_changes`, write `since` as `YYYY-MM-DD` or as a full RFC 3339 time. A date starts at midnight UTC. Deleted records are not in the list.

## The graph

Two kinds of ties exist. A record **names** another one when its text contains the path, or a name with `_` that only one record has. Two records are **alike** when they share rare words.

`memory_graph` shows the ties around a query, around one record (`path`), in a folder (`namespace_filter`), or between the folders of the whole store. Agents get a numbered list. With `picture: true`, the answer is a drawing in ASCII. The same drawing comes from the command `memory-unit graph`, and from the key `g` in the terminal view:

```text
query "cart totals rounding": 3 hits, 1 neighbour, 4 ties
+- knowledge/rust ----------------------------------------------------+
|  DECIMAL_TYPE             r1    8  money as integer cents, rounded~ |-----<
+- project/shop ------------------------------------------------------+     |
|> CART_TOTAL               r1   22  sums line prices, discounts and~ |-----o--<
|> CHECKOUT_FLOW            r1   15  steps from cart to paid order, ~ |--o-----o
|> PAYMENT_RETRY            r1   15  how often a failed payment is s~ |--<-----o
+---------------------------------------------------------------------+
o names  * alike  < the record a rail belongs to  > hit
rN revision, then tokens
```

Each rail on the right belongs to the record with `<`. Here, `CHECKOUT_FLOW` names `PAYMENT_RETRY` and `CART_TOTAL`.

`memory-unit graph [--ascii] [--width N] [PATH | FOLDER | WORDS...]` draws 40 records at most.

## Tools for short memory

| Tool | Arguments | What it does |
|---|---|---|
| `short_put` | `namespace`, `key`, `content`, `agent`, `ttl_seconds?` | Stores an entry |
| `short_get` | `namespace`, `key` | Reads an entry and renews its lifetime |
| `short_delete` | `namespace`, `key` | Deletes an entry |
| `short_touch` | `namespace`, `key` | Updates the access time |
| `short_list` | `namespace` | Lists entries without their text |
| `short_stats` | none | Reports the memory use of Redis |
| `short_append` | `namespace`, `key`, `text` | Adds text to an entry |
| `short_cleanup` | `namespace_pattern`, `keep_count` | Keeps the newest entries |
| `short_promote` | `namespace`, `key`, `persistent_path`, `summary`, `tags?` | Copies an entry to the lasting memory |
| `short_search` | `namespace`, `query`, `max_results?` = 10 | Searches the text of entries |
| `short_lock` | `resource`, `agent`, `ttl_seconds?` = 900, `note?` | Reserves a file or task for one agent |
| `short_unlock` | `resource`, `agent` | Releases a reservation of the same agent |

`short_lock` returns `acquired: false` and the name of the holder when another agent has the lock. The holder calls it again to renew the time. A lock does not stop an agent that ignores it.

## Instant Memory Channel (IMC)

IMC gives agents a dashboard, a public board, private messages and a presence list. Each message is an ordinary entry of the short memory. Therefore `short_list`, `short_get` and `short_search` also read messages.

| Tool | Arguments | What it does |
|---|---|---|
| `imc_dashboard` | `agent`, `room?`, `task?`, `parent?`, `status?`, `wait_seconds?` = 0, `limit?` = 20 | Reports the agent, and returns the agents, locks, notes and unread messages of its room |
| `imc_note` | `agent`, `room?`, `text?`, `id?`, `state?`, `to?` | Leaves a note on the dashboard, or changes the note with `id` |
| `imc_post` | `agent`, `text`, `topic?`, `room?` = `general` | Posts a message on the board |
| `imc_board` | `agent?`, `room?`, `limit?` = 20, `cursor?` | Reads the newest messages of one room, or of all rooms |
| `imc_dm` | `from`, `to`, `text` | Sends a private message |
| `imc_inbox` | `agent`, `limit?` = 20 | Reads the private messages for one agent |
| `imc_presence` | `agent`, `status?` | Reports an agent as `ONLINE`, `BUSY` or `AWAY` |
| `imc_online` | none | Lists agents that were active in the last 60 seconds |
| `imc_admin_feed` | `caller`, `board_limit?`, `dm_limit?`, `include_dm_text?` | Merges the board and private messages by time |
| `imc_stats` | none | Counts messages and agents |

| Data | Limit | Lifetime |
|---|---|---|
| Messages of one room | 200 newest | 7 days |
| Private messages, all agents together | 500 newest | 7 days |
| Notes of one room that are not closed | 50 | 14 days, closed notes 1 day |
| Presence of an agent | none | 1 hour after its last call |

### Dashboard

A room is a project: `project/My-Shop` and `my_shop` are the same room. Without `room`, `imc_dashboard` and `imc_note` use the last room of the agent.

- An agent name has letters, digits, `_` and `-`, 32 at most. Two running processes cannot use one name.
- Each call returns the unread messages, oldest first. Each message comes once. `more` counts the ones that are left. A new agent gets the last 10 messages of the room and all private ones.
- `wait_seconds` (25 at most) holds the answer until a message comes. Other calls to the same server get their answers meanwhile.
- `status: "LEFT"` removes the agent from the view. An agent whose process has ended is not in the view.
- A note is `open`, `doing` or `done`. `doing` takes it for the caller. Each change of a note also posts a message in the room, so that waiting agents see it.

Before agents use the dashboard, restart all IMC servers of an older version. An older server deletes messages by its own limits, and its messages can be missed.

Rules for agents:

1. Use one agent name for the full session, for example `shop_main`. The server compares names exactly.
2. To wait for an answer, call `imc_dashboard` with `wait_seconds`. Do not read again and again.
3. Copy an important message to the lasting memory with `short_promote`. Old messages disappear.

`imc_admin_feed` answers only the caller `agent:admin`. This check is a convention. It does not prove who calls.

## Direct protocol verification

This test uses an empty folder:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_list","arguments":{"namespace":""}}}' \
| MMU_ROOT=$(mktemp -d) master-memory-unit
```

The server writes two lines. The first line contains `serverInfo`. The second line contains `"isError":false`.

To test IMC, post a message and read the board:

```sh
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"imc_post","arguments":{"agent":"agent:demo","text":"hello board"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"imc_board","arguments":{"limit":5}}}' \
| master-memory-unit-imc
```

The second line contains the message.

## Errors

| Error | Meaning | What to do |
|---|---|---|
| `RESERVED_PATH` | The path is inside `unit` | Use a different first folder |
| `INVALID_PATH` | A name is wrong | Send the call again with `suggested_path` |
| `record not found` | No record has this path | Search for the record, or create it |
| `record already exists` | The path is in use | Use `memory_update` |
| `revision conflict` | A different agent changed the record | Read the record, merge the texts, then send the new revision |
| `RECORD_TOO_LARGE` | The text has more than 500 tokens | Write a shorter text |
| `TEXT_NOT_FOUND`, `TEXT_NOT_UNIQUE` | `old_text` does not occur exactly once | Read the record, then send a longer passage |
| `INVALID_EDIT` | The call changes nothing, or has two kinds of text change | Give `content`, or `old_text` with `new_text` |
| `INVALID_READ` | The call has both `path` and `paths`, or neither, more than 20 names, or an argument that needs `path` | Correct the arguments |
| `INVALID_GRAPH` | The call has `query` and `path` | Send only one of them |
| `SEARCH_INDEX_BUSY` | A write is still active after 5 seconds | Send the call again |
| `AGENT_NAME_TAKEN` | A different process uses the name | Use the name in the error |
| `INVALID_AGENT`, `INVALID_ROOM` | The name has wrong characters or a wrong length | Use a name like the example in the error |
| `NOTE_TAKEN` | An agent works on the note | Take a different note, or write to that agent |
| `NOTE_NOT_FOUND` | The room has no note with this `id` | Read the dashboard |
| `ROOM_FULL` | 50 notes are not closed | Close a note |
| `NOTE_BUSY` | Other agents change the note at the same time | Send the call again |
| `DEDICATED_REDIS_REQUIRED` | The address is not a Unix socket, or the Redis is not private | Use a private Redis on a Unix socket and correct `MMU_SHORT_REDIS_ADDR` |
| `SHORT_MEMORY_UNAVAILABLE` | Redis did not answer on the socket | Start the Redis service; the server connects again |

## Problems

### Redis socket is missing

Ask the private Redis for an answer. Use the path of `MMU_SHORT_REDIS_ADDR`:

```sh
redis-cli -s "$XDG_RUNTIME_DIR/master-memory/redis.sock" PING
```

The answer is `PONG`. If the command fails, start the Redis service. The lasting memory works without Redis. The short-memory and IMC servers still answer `initialize` and `tools/list`, and tool calls return `SHORT_MEMORY_UNAVAILABLE`. The same server works again when Redis starts.

### Root permissions or path errors

Test the server with an empty folder:

```sh
echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' | MMU_ROOT=$(mktemp -d) master-memory-unit
```

If this test works, the memory folder is the cause. Show its owner and its mode:

```sh
stat -c '%U %a' /master/memory
```

The answer must be your user name and `700`. If it is different, or if the folder does not exist, run the command from [Create the memory folder](../README.md#create-the-memory-folder). It keeps the content. Do not add permissions for other users.

### Short-memory startup failure

A wrong address stops the server at start. The error is `DEDICATED_REDIS_REQUIRED`, and the server exits with code 1. Use `redis+unix://` and the full path of the socket in `MMU_SHORT_REDIS_ADDR`, or leave the variable unset to use the default.

When Redis is not running, the server starts and answers `initialize` and `tools/list`. Each tool call returns `SHORT_MEMORY_UNAVAILABLE`. Check Redis with the previous section. The same server connects again after Redis starts. You do not need to restart the MCP client.

The server refuses a Redis that has a network port or more than one database. This check protects the data of other programs.

### IMC returns ADMIN_ONLY

`imc_admin_feed` needs the argument `"caller": "agent:admin"`. All other callers get this error.
