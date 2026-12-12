#!/usr/bin/env bash
# Measure the native work projection without the retired Electron IPC transport.
set -euo pipefail
[[ ${CI:-} == true && $(uname -s) == Linux ]] || { echo 'This probe is for Linux CI only.' >&2; exit 2; }
cd "$(git rev-parse --show-toplevel)/native/momo"
cargo test --release --locked -p momo-agentctl --lib agentctl::service::work::tests::item_cost::warm_comment -- --ignored --exact --nocapture
