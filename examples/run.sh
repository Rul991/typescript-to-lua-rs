#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

cargo build --release --quiet
tstl=./target/release/tstl

lua_bin=""
for candidate in lua lua5.4 lua5.3 luajit; do
  if command -v "$candidate" >/dev/null 2>&1; then
    lua_bin=$candidate
    break
  fi
done

if [ -z "$lua_bin" ]; then
  echo "No Lua interpreter found (tried lua, lua5.4, lua5.3, luajit)." >&2
  exit 1
fi

for dir in examples/*/; do
  name=$(basename "$dir")
  [ -f "$dir/tsconfig.json" ] || continue
  rm -rf "$dir/out"
  "$tstl" -p "$dir/tsconfig.json"
  echo "== $name =="
  (cd "$dir/out" && "$lua_bin" main.lua)
done
