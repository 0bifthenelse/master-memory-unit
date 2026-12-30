# Records: paths, evidence, tasks

## Paths
- Relative, no `.` or `..`. `unit`, `internal` and `trash` are reserved.
- The server stores lowercase folders and an uppercase record name, and answers with the final path. Hyphens and spaces in the record name become `_`.
- Names are singular and have no extension: `NOTE_3`, not `NOTES_3.md`.
- `INVALID_PATH ... suggested_path=X`: send once more with `X`.
- Summary, content and tags keep their case. Long dashes become `-`. A tag filter ignores case.

## Content
- One coherent topic: the fact, its source, the date it was seen, its scope, and when to check it again.
- Evidence label: `USER_STATED`, `TOOL_VERIFIED` or `INFERENCE`. A label records the origin. It does not make a fact eligible.
- `NONE` for an unknown source or date. Never invent one, and never renew a date without new evidence.
- Correction: replace the stale claim, keep the other valid facts.
- Sources disagree: keep both with their origin until current evidence decides.
- A project fact belongs to its project. The same fact never goes under both `project/` and `knowledge/`.

## Tasks
A to-do or reminder is a record of type `task`:

`memory_write {"path":"todo/shop/CALL_SUPPLIER", "summary":"Call the supplier", "content":"...", "agent":"agent:main", "type":"task", "status":"open", "date":"2027-03-01"}`

- `date` is the due or review date. `memory_agenda` lists open tasks by it.
- Finished: `memory_update` with `status` `done` or `cancelled`.
- The server clears tasks once a day. Done and cancelled ones go to the trash 7 days after their last write, open ones 14 days after their date. `memory_task_cleanup {"dry_run":true}` shows them first.

## Maintenance tools
Only on request, or for a concrete fault: `memory_validate`, `memory_reindex`, `memory_prune_empty`, `memory_normalize`, `memory_leak_audit`.
