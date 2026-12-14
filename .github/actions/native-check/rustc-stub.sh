#!/usr/bin/env bash
# RUSTC_WRAPPER of unit-shard.mjs for a leg that runs only some workspace crates' unit tests (native-check's
# `unit-crates`). Cargo calls it as `rustc-stub.sh <rustc> <args...>` for every compile of the leg's one
# `cargo test --workspace ...` build, so the leg keeps the whole workspace's feature resolution and unit set. A `-p` or
# `--exclude` subset would not: it drops `serde_json/arbitrary_precision`, `libc/extra_traits`, `zeroize/derive` and
# members' `test-support` features from the units it builds, so those tests would not be the ones the workspace runs.
#
# A lib-test compile (`--test`) of a source listed in NATIVE_UNIT_STUB_TESTS, or a lib compile (`--crate-type lib`) of
# one listed in NATIVE_UNIT_STUB_LIBS, compiles NATIVE_UNIT_STUB_SOURCE (an empty stand-in with one marker test) in
# its place: the unit tests another leg runs, and libs only those units link. Lists are absolute source paths, each
# between colons (":/a/src/lib.rs:/b/src/lib.rs:"). Everything else, and every stand-in too, runs through `exec`, so
# cargo's jobserver file descriptors and rustc's exit status reach cargo unchanged.
set -euo pipefail

args=("$@")
test=0
lib=0
src=-1
for ((i = 1; i < ${#args[@]}; i++)); do
	arg=${args[i]}
	case $arg in
	--test) test=1 ;;
	--crate-type=lib | --crate-type=rlib) lib=1 ;;
	--crate-type)
		next=${args[i + 1]:-}
		if [[ $next == lib || $next == rlib ]]; then lib=1; fi
		;;
	-*) ;;
	*.rs) if ((src < 0)); then src=$i; fi ;;
	esac
done

if ((src > 0)); then
	path=${args[src]}
	if [[ $path != /* ]]; then path="$(pwd -P)/$path"; fi
	if { ((test)) && [[ ${NATIVE_UNIT_STUB_TESTS:-} == *":$path:"* ]]; } ||
		{ ((!test && lib)) && [[ ${NATIVE_UNIT_STUB_LIBS:-} == *":$path:"* ]]; }; then
		args[src]=${NATIVE_UNIT_STUB_SOURCE:?NATIVE_UNIT_STUB_SOURCE is not set}
	fi
fi

exec "${args[@]}"
