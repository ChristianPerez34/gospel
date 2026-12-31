#!/bin/sh
set -u

if [ "$#" -eq 0 ]; then
  echo "Usage: sh scripts/watch-pr-checks.sh PR [PR ...]" >&2
  exit 2
fi

tmp=$(mktemp -d)
pids=""
status=0
cleanup() {
  trap - EXIT INT TERM
  if [ -n "$pids" ]; then
    kill $pids 2>/dev/null || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

index=0
for pr in "$@"; do
  index=$((index + 1))
  gh pr checks "$pr" --required --watch --interval 20 --fail-fast >"$tmp/$index.log" 2>&1 &
  pid=$!
  pids="$pids $pid"
done

for pid in $pids; do
  if ! wait "$pid"; then
    status=1
  fi
done
pids=""

index=0
for pr in "$@"; do
  index=$((index + 1))
  echo "== PR $pr =="
  cat "$tmp/$index.log"
done

exit "$status"
