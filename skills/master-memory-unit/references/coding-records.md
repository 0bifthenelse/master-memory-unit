# Coding records

During coding only three kinds of record are written without a request. Diffs, progress, build logs, conventions and facts from the repository stay out.
`<slug>` is the lowercase name of the project folder. Hyphens are allowed.

## 1. Architecture: `project/<slug>/ARCHITECTURE`
One record per project, 500 tokens at most, `FIELD=VALUE` lines:

- `PURPOSE`, `ROOT` (absolute path and host), `STACK`, `BUILD`, `RUN`, `SERVICES` (external services and data stores), `DOCS` (authoritative files).
- `TREE`: folders to depth 3, one line each: `path/ = role`. Skip generated and vendored folders (`target/`, `node_modules/`, `.git/`, `dist/`).
- `FEATURES`: `name = path[:symbol]` for entry points, routing, settings, persistence, authentication, background jobs and each main feature.

Places and roles only, no code. Over the limit: shorten the largest parts of `TREE` first, `FEATURES` last.
Write it before the final answer of the first coding task, also in a small project, from what you read during the task.
Update it when a folder, entry point, key feature, service or the stack changes, or when a path in it is wrong. Otherwise leave it.
It needs evidence and scope, not the other three conditions of autonomous retention.

## 2. Solution: `project/<slug>/solution/<TOPIC>`
A fix that is specific to the project, seen to work, and expensive to find: a hidden cause, or a workaround that no documentation has.
Content: `SYMPTOM`, `CAUSE`, `FIX`, `VERIFIED_BY`, `DATE`, versions. 200 tokens at most.

## 3. Knowledge: `knowledge/<domain>/<TOPIC>`
The same evidence and size, but true for any project: behaviour of a tool, library or platform that is not documented. Domain examples: `knowledge/rust`, `knowledge/debian`.
A solution that turns out to be general moves here with `memory_move`.

## Search and duplicates
- Before a write: one `memory_search` with `max_results` 3 in `project/<slug>` or `knowledge`. Same subject: update that record.
- For an error that may be known: one search in `project/<slug>/solution` and `knowledge`.
