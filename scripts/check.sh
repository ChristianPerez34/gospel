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
    cache_file=""
    if cache_key=$(python3 scripts/check_cache.py key 2>/dev/null); then
      git_common=$(git rev-parse --git-common-dir 2>/dev/null || true)
      case "$git_common" in
        /*) cache_root="$git_common" ;;
        *) cache_root="$PWD/$git_common" ;;
      esac
      if [ -n "$git_common" ]; then
        cache_file="$cache_root/gospel-check-cache/push-$cache_key"
        if python3 scripts/check_cache.py fresh "$cache_file" 900 2>/dev/null; then
          echo "Gate: cached push checks (exact inputs, fresh success, exit 0)"
          exit 0
        fi
      fi
    fi
    check bun run clippy
    check bun run test
    check cargo test --locked --manifest-path src-tauri/Cargo.toml
    check spock spec/
    check bun run version:check
    if [ -n "$cache_file" ]; then
      python3 scripts/check_cache.py write "$cache_file" "$cache_key" || true
    fi
    ;;
  *) echo "Expected commit or push" >&2; exit 2 ;;
esac
