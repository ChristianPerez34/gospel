#!/bin/sh
set -eu

[ -z "${CI:-}" ] || exit 0
git rev-parse --git-dir >/dev/null 2>&1 || exit 0
path=$(git config --get core.hooksPath || true)
[ "$path" != .githooks ] || exit 0
for hook in "$(git rev-parse --git-common-dir)"/hooks/*; do
  case "$hook" in *.sample) continue ;; esac
  if [ -x "$hook" ]; then path=$hook; break; fi
done
if [ -n "$path" ]; then
  echo "Existing hooks preserved. Chain .githooks/pre-commit and .githooks/pre-push manually." >&2
  exit 0
fi
git config --local core.hooksPath .githooks
