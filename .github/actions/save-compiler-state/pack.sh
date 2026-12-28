#!/usr/bin/env bash
# run from native/momo. Publish only a complete archive, including on ENOSPC.
set -euo pipefail
archive="$RUNNER_TEMP/incremental.tar.zst"
partial=$(mktemp "$RUNNER_TEMP/packing-XXXXXX")
trap 'rm -f "$partial"' EXIT
tar -C "target/$1/incremental" -cf - . | zstd "$2" -1 -c > "$partial"
mv "$partial" "$archive"
