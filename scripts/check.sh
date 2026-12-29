#!/bin/sh
set -eu

check() {
  start=$(date +%s)
  status=0
  "$@" || status=$?
  echo "Gate: $* ($(( $(date +%s) - start ))s, exit $status)"
  return "$status"
}

case "${1:-}" in
  commit)
    check biome check .
    check bun run typecheck
    check bun run rustfmt
    check bun run agent-contracts
    ;;
  push)
    check bun run clippy
    check bun run test
    check cargo test --locked --manifest-path src-tauri/Cargo.toml
    check spock spec/
    check bun run version:check
    ;;
  *) echo "Expected commit or push" >&2; exit 2 ;;
esac
