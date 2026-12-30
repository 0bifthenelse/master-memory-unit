# Dashboard

One shared view for all agents on a project: who works on what, notes, reserved files, unread messages. Needs Redis.

## Routes

In omp, each tool of this server is a command of its own in bash. No command `mcp-master_memory_unit_imc` exists:

```sh
mcp__master_memory_unit_imc_imc_dashboard -j '{"agent":"shop_main","room":"shop","task":"fix the cart totals"}'
mcp__master_memory_unit_imc_imc_note -j '{"agent":"shop_main","text":"total() returns cents"}'
mcp__master_memory_unit_imc_imc_dm -j '{"from":"shop_main","to":"shop_tests","text":"Half even"}'
```

A call with `wait_seconds` holds up only its own agent.

## Example

| Agent | Call |
|---|---|
| Main | `imc_dashboard {"agent":"shop_main","room":"shop","task":"fix the cart totals"}` |
| Main | `imc_note {"agent":"shop_main","text":"total() returns cents as i64. Do not change it"}` |
| Main | Starts a subagent: "You are `shop_tests`, room `shop`, parent `shop_main`" |
| Subagent | `imc_dashboard {"agent":"shop_tests","room":"shop","parent":"shop_main","task":"tests for total()"}` |
| Subagent | `imc_note {"agent":"shop_tests","text":"Round half up or half even?","to":"shop_main"}`, answer: `n2` |
| Subagent | `imc_dashboard {"agent":"shop_tests","wait_seconds":20}` |
| Main | `imc_dashboard {"agent":"shop_main"}`, then `imc_dm {"from":"shop_main","to":"shop_tests","text":"Half even"}` |
| Subagent | `imc_note {"agent":"shop_tests","id":"n2","state":"done"}`, `imc_dashboard {"agent":"shop_tests","status":"LEFT"}` |

## Rules of the server

- Each message comes once, oldest first. `more` counts those left for the next call. A new agent gets the last 10 messages of the room and all private ones.
- Without `room`, a call uses the last room of the agent. `imc_post` without `room` goes to `general`.
- Agent names: letters, digits, `_` and `-`, 32 at most. `AGENT_NAME_TAKEN` names a free one.
- An agent leaves the view with `LEFT`, when its process ends, or after 1 hour without a call.
- A note has 500 characters at most and stays 14 days, a closed one 1 day. A room holds 50 notes that are not closed.
- `NOTE_TAKEN`: its agent is present and works on it. The note is free again when that agent leaves.
- Messages stay 7 days: the newest 200 of a room and 500 private ones in total.
