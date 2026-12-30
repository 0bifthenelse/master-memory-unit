#!/bin/sh
# Fails on a wrong file name (not lowercase, no real extension), a committed file that git ignores,
# or a Rust file over 600 lines.
set -eu
export LC_ALL=C
cd "$(git rev-parse --show-toplevel)"

wrong_names=$(git ls-files --cached --others --exclude-standard \
    | grep -vE '(^|/)(Cargo\.toml|Cargo\.lock|README\.md|SKILL\.md)$' \
    | grep -vE '^(\.?[a-z0-9][a-z0-9_-]*/)*(\.gitignore|pre-commit|[a-z0-9][a-z0-9_-]*(\.[a-z0-9]+)+)$' || true)
ignored_files=$(git ls-files --cached --ignored --exclude-standard)

long_files=$(git ls-files --cached --others --exclude-standard '*.rs' | while read -r file; do
    [ ! -f "$file" ] || [ "$(wc -l < "$file")" -le 600 ] || echo "$file"
done)

[ -z "$wrong_names$ignored_files$long_files" ] && exit 0
printf 'Wrong names:\n%s\nCommitted but ignored:\n%s\nOver 600 lines:\n%s\n' "$wrong_names" "$ignored_files" "$long_files" >&2
exit 1
