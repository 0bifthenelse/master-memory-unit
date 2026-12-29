#!/bin/sh
# Fails on a wrong file name (not lowercase, no real extension) or a committed file that git ignores.
set -eu
export LC_ALL=C
cd "$(git rev-parse --show-toplevel)"

wrong_names=$(git ls-files --cached --others --exclude-standard \
    | grep -vE '(^|/)(Cargo\.toml|Cargo\.lock|README\.md|SKILL\.md)$' \
    | grep -vE '^(\.?[a-z0-9][a-z0-9_-]*/)*(\.gitignore|pre-commit|[a-z0-9][a-z0-9_-]*(\.[a-z0-9]+)+)$' || true)
ignored_files=$(git ls-files --cached --ignored --exclude-standard)

[ -z "$wrong_names$ignored_files" ] && exit 0
printf 'Wrong names:\n%s\nCommitted but ignored:\n%s\n' "$wrong_names" "$ignored_files" >&2
exit 1
