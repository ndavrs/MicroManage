#!/usr/bin/env bash
# Fails if micromanage-core or micromanage-mcp depends on a UI crate or on an
# HTTP or TLS crate. Core must stay testable on its own, and neither may reach
# the network. Only core is also kept free of async runtimes: the MCP SDK needs
# tokio, for stdin and stdout.
set -euo pipefail
cd "$(dirname "$0")/.."
both='gpui|gpui-component|gpui_platform|egui|eframe|winit|reqwest|hyper|ureq|curl|isahc|h2|rustls|native-tls|openssl'
check() {
  local tree bad
  tree=$(cargo tree -p "$1" -e normal --prefix none)
  if bad=$(printf '%s\n' "$tree" | grep -E "^($2) " | sort -u) && [ -n "$bad" ]; then
    echo "$1 must not depend on these crates:" >&2
    echo "$bad" >&2
    exit 1
  fi
  echo "$1: no UI or network dependencies"
}
check micromanage-core "$both|tokio|async-std|smol"
check micromanage-mcp "$both"
