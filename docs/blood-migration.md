# Rust and Blood pilots for Momo tooling (#1409)

## v0.18.76 integration candidate

The Momo CLI links [momo-package-probe](../native/momo/crates/package-probe/Cargo.toml).
Its offline `package-layout <app-folder>` command returns JSON with the resource
directory and long-lived executable. It resolves paths even for incomplete trees.
The local [package preflight](../native/blood/preflight.ts) uses those paths for
the full [artifact scan](../scripts/verify-no-node.ts). It never launches the
inspected package. Supply a trusted CLI built from this checkout.

Blood remains optional source tooling. The 375 pilots, replay driver and
[fixture verifier](../native/blood/verify.ts) stay out of the app, build and
required release checks. The compiler is installed separately. Keep the
[Blood 0.0.28 MIT notice](../native/blood/BLOOD-LICENSE.txt) with toolchain
copies and retain upstream third-party and Unicode notices. See milestone 76
for the screen, preview, renderer, usage and Node filename checks.

From the repository root on the Mac mini, set `MOMO_SCRATCH_DIR` to a private
temporary folder and `STAGED_APP` to a package directory.

```sh
export CARGO_TARGET_DIR="/Volumes/BACKUP/momo-build/${PWD##*/}/target"
(cd native/momo && cargo build --locked -p momo-cli)
cli="$CARGO_TARGET_DIR/debug/momo"
bun native/blood/package-parity.ts "$cli"
bun native/blood/preflight.ts package "$cli" "${STAGED_APP:?}"
```

On Windows use a local Cargo target directory and `debug/momo.exe`. Cargo tests
cover both path conventions without invoking Bun or Blood. The separate parity
check invokes the real CLI for 144 fixtures and compares both paths with the
TypeScript reference. Together with the 492,362 Blood comparisons this gives
492,506 cases, including 1,674 additional cases for landing and worker state.
Platform packaging, launch checks and timing still belong to the
release workflow.

## Parallel migration from milestone 15

Choose Rust for native file access, OS behavior and cross-platform deployment contracts.
The original standalone crate now shares the native workspace and its incremental
cache. Production authentication, security, cryptography, TLS
and durable application data stay with Rust owners and outside these pilots.

Use Blood for deterministic computation, parsers, layout and internal validation. Preserve
the existing reference comparisons. When build slots are busy, run the light Blood checks
first and defer Cargo. Never rebuild the app workspace for a pilot.

| Track | Baseline at `8c30da827` | Milestone 15 scope | Evidence required per unit |
| --- | --- | --- | --- |
| Rust | 0 isolated modules | Resolve resources and executables in synthetic package trees from `scripts/verify-no-node.ts` | Targeted offline check, tests, formatting, Clippy, TS parity and one-line rebuild timings |
| Blood | 68 modules, 39,855 comparisons, 136 native tests | Search query normalization, listbox navigation, keyboard geometry and Markdown fences | Native build and tests, zero lint findings, TS parity and one-line check timing |

These historical counts cover the original isolated pilots.
For a future Windows x64 run, use the native ZIP and prerequisites below on a Windows
machine, then run the same fixture verifiers and Rust crate tests there. Record build,
test and incremental times separately. Before any Blood runtime connection, test a standalone
child process with synthetic inputs, bounded output, timeouts and a TypeScript fallback
for missing or incompatible binaries. Blood runtime wiring remains pending.

## Toolchain decision

Use the [Anomaly Blood 0.0.28 release](https://github.com/anomalyco/blood/releases/tag/v0.0.28).
The [MIT license](https://github.com/anomalyco/blood/blob/v0.0.28/LICENSE) requires
retaining the copyright and permission notices in copies or substantial portions.
No compiler, runtime or library is vendored. Review third-party notices before distribution.
[Upstream](https://github.com/anomalyco/blood/blob/v0.0.28/README.md) describes early
pre-alpha, no compatibility guarantee before 1.0, known ownership-checker gaps and
unaudited cryptography and TLS. Pin the toolchain and repeat comparisons before upgrades.

| [Target](https://github.com/anomalyco/blood/blob/v0.0.28/docs/targets.md) | Feasibility |
| --- | --- |
| macOS arm64 | Native release and upstream CI. Requires macOS 15+ and Xcode Command Line Tools. Momo supports macOS 14, so this cannot become a required app dependency. |
| Windows x64 | [Experimental native ZIP and upstream CI](https://github.com/anomalyco/blood/blob/v0.0.28/docs/windows-bootstrap.md). Windows 10/11, Clang 16+, lld-link, Visual Studio C++ tools and Windows SDK. Use BLOOD_CPU=x86-64 without AVX2. Unmeasured here. |
| Cross-compilation | The documented bootstrap can emit LLVM IR for x86_64-pc-windows-msvc on macOS. Finish linking and run tests on Windows. No cross-target build or Windows execution was attempted. |

Future optional GitHub Actions jobs could verify the pinned archive on Apple Silicon
macOS 15+ and a Windows x64 runner with those tools, then run the same native comparisons.
No workflow change or dispatch. At baseline `6a27b19f9` only ci.yml, mac-main.yml and
release.yml accept pushes, all on main, and release also requires package.json.

## Reproduce the Mac measurement

From the repository root, extract the release archive into the ignored local directory
after matching its GitHub asset SHA-256. Use a fresh private working directory and cache
for a first build. Keep environment changes inside the subshell.

```sh
(
  set -eu
  local_dir="$PWD/native/blood/.local"
  archive="$MOMO_SCRATCH_DIR/blood.tar.gz"
  echo "67037f4b13d6e8eacfd9f320dac2a02f9f6fe393263bed06d02ba281db2d9ee1  $archive" | shasum -a 256 -c -
  mkdir -p "$local_dir/0.0.28" "$local_dir/home"
  tar -xzf "$archive" -C "$local_dir/0.0.28"
  export HOME="$local_dir/home" TMPDIR="$MOMO_SCRATCH_DIR"
  blood="$local_dir/0.0.28/blood"
  cd "$(mktemp -d "$TMPDIR/probe.XXXXXX")"
  "$blood" new hello
  cd hello
  time "$blood" build -o hello
  ./hello
  "$blood" check
  # Edit only the return string of greet() before each timed check.
  time "$blood" check
  # Restore the original string before running the generated test.
  "$blood" test
)
```

Apple M4, macOS 27.3 arm64, existing Apple Clang 21, Blood 0.0.28 (#43475fb3).
The first native build took **911.73 ms** excluding download and scaffolding. The
arm64 executable printed `hello from hello` and the restored test passed (1/1).
A baseline check took 51.49 ms. Appending a different digit to the same return
string each time took 29.88, 18.88, 19.89, 20.04 and 20.43 ms per check
(**median 20.04 ms**). Wall time surrounds each synchronous CLI call using Node
performance.now(), including process startup and excluding the edit. The release
includes a standard library store. This small example does not predict app build time.

## Pilot order

| Order and source | Benefit and comparison | Maintenance and CI risk |
| --- | --- | --- |
| 1. [workerBudget](../scripts/worker-budget.ts) | Compute a worker count from explicit cores, available bytes and total bytes. Compare floors and memory clamps. | Keep the TS arithmetic order. Leave OS probes and actual worker scheduling untouched. |
| 2. [lock-stats percentile](../scripts/lock-stats.ts) | Reproduce nearest-rank latency on sorted samples, including empty and out-of-range ranks. | Preserve rounding at rank boundaries. Leave log access and lock management untouched. |
| 3. [shard deal](../scripts/shard-deal.ts) | Compare full shard lists for synthetic file costs, including ties and empty shards. | Preserve JS UTF-16 order and first-shard ties. An ordering change could skew CI duration, so keep CI using TS. |

Each pilot needs a native build, Blood tests, direct comparison with its original
function, and a timed check after a single-line edit in a disposable copy.

## Run the pilots

With the toolchain unpacked as above, run `bun native/blood/verify.ts` at the repository
root. Set `MOMO_SCRATCH_DIR` to a disposable directory if running outside Momo.
This checks the compiler version, runs native tests without verdict reuse, builds
each entry point there and compares decoded JSON arrays against the TS functions.
The stdin interface takes a batch of synthetic cases up to 1 MiB. For worker_budget
use positive integral cores, nonnegative integral total bytes and nonnegative free
bytes (including fractional estimates), all within JavaScript's safe number range.

For percentile, pass ascending finite millisecond values in `sorted` and a finite
percentile `p`. The empty result is zero. The nearest rank clamps to the first
or last sample outside the normal range. Input sorting stays with the caller.

For shard_deal, pass a positive integer `total` and `files` with valid Unicode
`file` names and finite nonnegative `seconds`. Use trusted test sizes since output
includes every shard. Zero shards is outside the comparison domain and returns
JSON null. The result includes empty shards and preserves duplicate names.

The lock_summary extension reuses the percentile calculation for
[`summarize`](../scripts/lock-stats.ts). Each case supplies an array of synthetic
`key`, `waitedMs`, and `heldMs` records after grouping keys have been selected.
Totals use ascending samples, and complete ties retain the first appearance
of each key. No log reader or lock operation is part of the port.

| Pilot | TS matches | Single-line check (ms) | Edit in a disposable copy |
| --- | ---: | ---: | --- |
| worker_budget | 224 | 35.00 | floor to ceil |
| percentile | 131 | 27.90 | ceil to floor |
| shard_deal | 120 | 33.32 | strict to inclusive load comparison |
| lock_summary | 105 | 31.57 | p90 to p95 |

Each row is a single wall-time sample after a baseline check of that revision.
The edited copies only exercise type checking. Native tests and output comparisons
run on the unchanged sources.

## Second milestone

Each comparison uses synthetic inputs and the original TypeScript function. Run
`momo check --light -- bun native/blood/verify.ts` with the local tools on PATH.
Keep the pilots independent of CI jobs, live command lines and stored reports.

| Order and source | Comparison boundary | Maintenance risk |
| --- | --- | --- |
| 1. [CostSequencer.sort](../scripts/vitest-sequencer.ts) | Compare ordered input indices with cold and warm native caches, cached failures, durations and ties. Stub only host staging and temporary allocation. | Carry the native flag and resolved duration as inputs. Keep file discovery and cost lookup in TS. |
| 2. [releaseSpecSeconds](../scripts/e2e-shard-costs.ts) | Average test time across synthetic reports, including skipped cases and retries. | Missing files must stay out of the denominator. Preserve map order. |
| 3. [parseSince](../scripts/lock-stats.ts) | Parse time windows and distinguish all history from malformed arguments. | Preserve decimal syntax, units and rejection of surrounding spaces. |
| 4. [slotRows](../scripts/lock-stats.ts) | Group synthetic slot timings and compare totals and busy fractions for positive spans. | Preserve legacy slot labels, code-unit ordering and ratios above one. |

Measurements follow the single-line procedure above. The test cases exercise
the original functions on synthetic data, with no CI or native app build.

| Entry | Matches | Check (ms) | Temporary edit |
| --- | ---: | ---: | --- |
| sequence | 160 | 32.64 | duration comparison from > to >= |
| release_costs | 128 | 38.41 | change milliseconds divisor to 100 |
| since | 251 | 32.26 | add 1 ms to the minute multiplier |
| slot_rows | 144 | 39.05 | reverse slot label order |

The sequence result lists zero-based input indices. Release costs are an ordered
array of file and seconds pairs so the comparison includes map iteration order.
For since, `ms` and `error` are both null for an unbounded window because JSON
cannot encode infinity. Malformed input carries the original CLI error text.
For slot_rows, use the original ASCII lock kinds and positive finite spans.
Omit `slot` for legacy records. These rows reuse the first milestone's summary.

## Third milestone

The same local verifier compares pure calculations. These entry points never
start workers, sample a process, publish notes, query a registry or load a UI.

| Order and source | Synthetic input and result | Maintenance boundary |
| --- | --- | --- |
| 1. [workersFor](../scripts/lock-slots.ts) | Divide an explicit job budget across busy suites. | Preserve the minimum of one and encode an unset worker override as JSON null. |
| 2. [cpuTimeMs](../scripts/session-footprint.ts) | Convert decimal CPU times to milliseconds. | Preserve day and hour prefixes and JavaScript rounding at half milliseconds. |
| 3. [changelogSummary](../src/shared/release-summary.ts) | Extract the opening paragraph or list item from Markdown. | Keep locale-dependent sentence segmentation in TS. |
| 4. [version helpers](../src/shared/version.ts) | Compare dotted versions and prerelease identifiers, including invalid inputs. | Match the repository's comparison and fallback rules, with no updater integration. |
| 5. [fillText](../src/shared/fill-text.ts) | Substitute translated placeholders and derive plurals. | Supply stringified parameter values, preserve explicit overrides and never rescan replacements. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| suite_workers | 256 | 32.80 | raise minimum allocation to two |
| cpu_time | 181 | 30.54 | change half-millisecond tie rule |
| changelog | 186 | 24.04 | change heading marker from # to ## |
| versions | 930 | 27.78 | include equal versions in the newer flag |
| fill_text | 360 | 45.70 | change the default plural key |

Use integral nonnegative worker counts and decimal CPU fields in the format
reported by ps. The adapter represents non-finite CPU results as null. The
version cases compare order, the newer flag and the latest major together.
An absent installed version has no order and always sets the newer flag.
The text pilots share JavaScript whitespace handling for trimming. The TS
adapter stringifies translation parameters before the Blood call and feeds
the original string or number values to the reference function.

## Fourth milestone

These pilots compare in-memory projections. No Git commands, sidebar changes,
window operations or Playwright discovery are involved in the Blood programs.

| Order and source | Input and comparison | Boundary to preserve |
| --- | --- | --- |
| 1. [Git status](../src/shared/git-status.ts) | Classify synthetic porcelain strings for conflicts and staging. | Unmerged paths override the index state. Missing columns count as spaces. |
| 2. [orderByManual](../src/shared/sidebar-rows.ts) | Sort row indices from keys, pin membership, manual positions and timestamps. | Preserve input order for ties and the last manual position for repeated keys. |
| 3. [holdPlaces](../src/shared/sidebar-rows.ts) | Refresh visible rows in place using drop or placeholder behavior. | Ignore newly added rows until the list is released. Use the latest matching row. |
| 4. [splitForPlacement](../src/shared/split-layout.ts) | Compute axis, ratio and pane order for two supplied leaves. | Keep optional pane views and the identity of each tab. |
| 5. [planShards](../scripts/e2e-shard.ts) | Estimate costs from valid synthetic suite trees and compare complete shard lists. | Reuse shard_deal, preserve nested groups, skipped cases, capture weights and measured overrides. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| git_status | 114 | 28.43 | replace DD with MM in the conflict test |
| manual_order | 180 | 33.68 | reverse the manual index comparison |
| hold_places | 168 | 62.27 | invert the placeholder flag |
| split_placement | 192 | 34.21 | change the split ratio to 0.6 |
| e2e_plan | 160 | 34.47 | increase estimated seconds per test from three to four |

Manual ordering returns input indices so repeated keys remain distinguishable.
Held rows exercise the default merge and both removal policies on synthetic
key, label and departure fields. Split placements use normalized leaves.
The E2E planner reads only the list reporter fields needed for planning. For
positive shard counts the verifier compares the exact ordered selector lists,
mapping missing file and invalid title errors to null on both sides. It does
not compare the wording of those two exceptions.

## Fifth milestone

These pilots take synthetic values only. They never close tabs, create refs,
inspect a checkout or read a transcript. The existing TypeScript functions
remain the reference and the application keeps using them.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. [closeScopeKeys](../src/shared/split-layout.ts) | Ordered keys selected around a pane | Use the first matching anchor. Exclude all copies for “others”. |
| 2. [formatChatDuration](../src/shared/chat/duration.ts) | Localized elapsed time | Floor nonnegative seconds, preserve custom units and unbounded hour counts within safe integers. JSON null represents nonfinite seconds. |
| 3. [reasoningHeadline](../src/shared/chat/reasoning-headline.ts) | Heading kind and optional duration | Use numeric milliseconds or omitted times. Leave date string parsing to the host. |
| 4. [worktreeBranchPrefix](../src/shared/worktree-branch.ts) | Trimmed string or null | Test segment rules and the 40-character limit on strings only. |
| 5. [workspaceProjectOf](../src/shared/sidebar-rows.ts) | Project label from synthetic path strings | Prefer a unique exact basename, then a unique match with a seven-digit lowercase hex suffix. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| close_scope | 249 | 40.32 | invert left-side selection |
| chat_duration | 176 | 34.08 | shift the hour boundary by one second |
| reasoning_headline | 170 | 28.18 | reject equal start and end times |
| branch_prefix | 271 | 24.61 | lower the prefix limit to 39 |
| workspace_project | 1000 | 39.49 | exclude f from the hex suffix |

## Sixth milestone

Each pilot consumes synthetic JSON. No Git, filesystem, preferences or process
queries run inside these pilots. The optional verifier imports only the
reference functions and their data. Application and CI entry points stay unchanged.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. [parseWorktreeList](../scripts/build-native.ts) | Ordered paths in NUL-delimited Git output | Preserve whitespace and duplicates while skipping bare and prunable entries. |
| 2. [worktreeFolderSlug and isMomoWorktreeFolder](../src/shared/project-origin.ts) | Folder name and classification | Share the workspace path rules and recognize legacy names only with a complete suffix. |
| 3. [projectDisplayName and worktreeLabel](../src/shared/project-origin.ts) | Project and worktree labels | Separate missing and empty branches, trim agent titles and preserve the supplied fallback. |
| 4. [migrateThemeName and systemThemeFor](../src/shared/theme-names.ts) | Selection and both system schemes | Supply the current and retired IDs from TypeScript to avoid a second palette registry. |
| 5. [parsePs](../scripts/session-footprint.ts) | Ordered process rows from synthetic text | Reuse CPU time conversion, preserve command spacing and scale RSS from KiB to bytes. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| worktree_list | 171 | 39.69 | require a space after prunable |
| worktree_folder | 339 | 29.42 | require uppercase GUI in the legacy prefix |
| project_label | 204 | 29.96 | replace the middle dot with a slash |
| theme_pair | 729 | 33.67 | invert the theme candidate comparison |
| ps_rows | 336 | 73.63 | change the RSS multiplier to 1000 |

The label cases supply an origin with a nullable worktree. The theme matrix
tests all pairs of 27 inputs, including null. The process parser accepts
decimal PID, parent and RSS fields from synthetic listings and the same CPU
clock formats as the cpu_time pilot. Both sides encode nonfinite CPU times
as JSON null. No pilot invokes the Rust build or the process sampler.

## Seventh milestone

The inputs are synthetic text, model rows, usage windows and process samples.
The pilots have no model switching, account lookup, refresh or sampling side
effects. Only their JSON results are compared with the TypeScript helpers.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. [parseModelRestoreFailure](../src/shared/model-restore.ts) | Extract the first matching selector | Ignore echoed templates and strip only trailing dots and colons. |
| 2. [concreteModels](../src/shared/model-restore.ts) | Filter model rows and repair placeholder names | Preserve actual IDs, even those ending in /default. Compare values and ordering only. |
| 3. [primaryWindow and hasMeasuredWindows](../src/shared/usage-overview.ts) | Selected index and presence of measurements | Prefer an explicit ID even without a measurement. Zero is a measurement. |
| 4. [roleOf](../scripts/session-footprint.ts) | Classify synthetic command lines | Main PID wins. Keep substring precedence and the RPC mode word boundary. |
| 5. [appTree and detachedWorkers](../scripts/session-footprint.ts) | Rebuild ordered rows from two samples | Use unique PIDs and acyclic trees. Keep session ownership and append new detached workers once. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| model_failure | 200 | 21.24 | accept an asterisk in place of a plus |
| model_catalog | 486 | 28.02 | remove the at sign from the reserved suffix |
| usage_window | 635 | 32.62 | invert the primary ID comparison |
| process_role | 338 | 29.16 | treat a hyphen as a word character instead of an underscore |
| process_tree | 192 | 32.56 | change the detached parent PID from one to two |

The catalog pilot compares IDs and optional names, including the existing
model fixture values. The usage pilot receives only the primary ID and an
ordered list of IDs and optional measurements. The tree pilot takes prior
PIDs and current PID, parent and command triples. It compares the detached
PID list and every ordered triple with its role and optional session. The
reference's unchanged CPU and memory counters are omitted on both sides.

## Eighth milestone

These offline pilots exercise the selection and reporting helpers used by
local checks. They take synthetic data and never dispatch a workflow, run a
command from the data, acquire a build lock, start a browser or install one.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. [jobState and changedLines](../scripts/watch-run.ts) | Ordered job updates against a prior snapshot | Only completed jobs with a conclusion show it. Repeated names compare against the same snapshot. |
| 2. [commandKind](../scripts/lock-log.ts) | Classify command text | Keep gate, Playwright, Vitest and build precedence, including word and whitespace boundaries. |
| 3. [biomeFiles](../scripts/changed-scope.ts) | Ordered file list | Match the original root and directory rules, case-sensitive extensions and duplicates. |
| 4. [browsersNeeded](../scripts/e2e-browsers.ts) | Browser names from synthetic named imports | Preserve alias handling, type exclusions and canonical order across imports. |
| 5. [missingBrowsersNotice](../scripts/e2e-browsers.ts) | Exact warning text or null | Keep spec order, singular and plural wording and the supplied order of missing browsers. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| job_changes | 240 | 29.16 | select conclusions for queued jobs |
| command_kind | 750 | 21.90 | change the gate path separator from slash to hyphen |
| biome_files | 221 | 47.00 | replace the CSS suffix with SCSS |
| browser_imports | 256 | 33.50 | reverse the browser order |
| browser_notice | 256 | 31.39 | raise the plural threshold by one |

## Ninth milestone

These pilots exercise [split-layout](../src/shared/split-layout.ts) on synthetic in-memory trees only.
[The fixtures](../native/blood/layouts.ts) encode a branch as an axis, ratio and two ordered children,
and a leaf as a pane with no children. They compare complete results, including surviving subtrees.
The pilots assume valid nodes and unique pane keys. They never load window state or open views.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. splitLeaves, leafKey, splitTabIds, findSplitLeaf | Reading order and lookup | Several views can belong to one tab. Keep its first occurrence. |
| 2. updateSplitRatio | Tree after a drag | Clamp the selected divider only. A path through a leaf has no effect. |
| 3. mapSplitTabs | Renamed and remaining panes | Missing mappings drop every view of that tab. Preserve surviving ratios. |
| 4. placeSplitLeaf | Tree after insertion or move | Files and preview have one pane each. Keep the original if the target disappears. |
| 5. viewAfterPick | Visible and remembered layouts | Keep focus within a visible split, recall a hidden split or show a single tab. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| split_inventory | 224 | 45.82 | change the view key separator to @ |
| split_ratio | 224 | 33.82 | raise the lower divider bound to 0.25 |
| split_tabs | 224 | 35.67 | reset surviving dividers to 0.5 |
| split_move | 448 | 30.16 | swap files for terminal in the single-view rule |
| split_pick | 224 | 31.17 | identify retained splits by their child count |

## Tenth milestone

The geometry pilots take synthetic finite CSS pixel measurements. They use the renderer's
pure functions as references without mounting components, reading preferences or measuring a window.
The [shared geometry](../src/shared/boot-shell-geometry.json) supplies the reference widths.
The Blood constants are local to the pilots so the comparison catches changes in the reference.
Grid comparisons cover both axes at every thousandth from 0.2 through 0.8 plus the fractions
1/3 and 2/3. The second share keeps the exact decimal spelling of the JS subtraction.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. [fitSides](../src/renderer/components/layout/side-widths.ts) | All nine output fields | Account for the fixed rail and touch minimum. Shrink the panel before the list. |
| 2. [expandedPanelWidth](../src/renderer/components/layout/side-widths.ts) | Expanded width | Round the requested share and respect the current width and available space. |
| 3. [paneRoom and laidOut](../src/renderer/components/layout/session-room.ts) | Raw and rounded dimensions | Subtract the divider on one axis. Round to 1/64 px only for layout. |
| 4. [splitFits](../src/renderer/components/layout/session-room.ts) | Visibility for a whole tree | Propagate unrounded dimensions to both children and check both minima at each leaf. |
| 5. [splitGrid](../src/renderer/components/layout/session-room.ts) | Both CSS grid tracks | Compare the full strings, including the complementary share and divider. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| side_fit | 672 | 38.70 | raise the minimum session width by one pixel |
| panel_expand | 224 | 39.29 | subtract one pixel before applying the share |
| pane_room | 192 | 26.89 | widen the divider to six pixels |
| split_fits | 708 | 26.47 | raise the minimum leaf height to 221 pixels |
| split_grid | 1,206 | 42.87 | shorten the unsplit track to 1fr |

## Eleventh milestone

[Graph fixtures](../native/blood/graph.ts) compare the pure geometry in
[graph-geometry.ts](../src/renderer/components/home-repo/graph-geometry.ts) using synthetic coordinates.
No documents, canvas, DOM, React or stored graph state are needed. Inputs use finite screen and
graph coordinates, positive camera scales and ordered outlines. The camera receives the same
Float32 positions as the original function, serialized as numbers.
Each label-space case holds a list of distinct boxes and a batch of queries. An optional index
references the one occupied box a query may ignore, even if another box has identical bounds.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. fitCamera | Centre and zoom | Empty input, a missing final y, default padding and scale bounds. |
| 2. convexHull | Ordered outline vertices | Retain the reference order for collinear, duplicate and very small sets. |
| 3. clusterAt | Selected outline index | Zoom-dependent reach, strict outer boundary and equal-distance ties. |
| 4. labelBox | Four screen coordinates | Keep the label gap on all four sides and fractional dimensions. |
| 5. LabelSpace | Availability of a sequence of candidate boxes | Touching edges are free. Ignore only the specified box by identity. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| graph_camera | 256 | 76.52 | raise the default zoom floor to 0.02 |
| graph_hull | 288 | 34.58 | keep collinear points in each chain |
| graph_cluster | 306 | 36.61 | lower the padding scale cap to 1.1 |
| graph_label | 384 | 32.63 | increase the label gap to five pixels |
| graph_space | 384 | 27.55 | halve the spatial cell size to 32 pixels |

## Twelfth milestone

[Colour fixtures](../native/blood/colors.ts) exercise the pure functions in
[theme-color.ts](../src/renderer/lib/theme-color.ts) with synthetic strings and finite numbers.
No theme preferences, files or browser state enter the comparison. RGB tuples travel as named
channels. The parser returns the original exception message alongside a null result on failure.
Hue covers every three-digit hex code. The compositing cases also pin a quirk of the original
parser. A dot-only alpha matches its pattern and yields `#NaNNaNNaN` over a valid base.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. hexToRgb | RGB channels or error message | Trim JS whitespace, expand three digits and reject invalid digits and lengths. |
| 2. rgbToHex | Lowercase hex text | Clamp and round each channel and retain both digits. |
| 3. mix | Blended hex text | Interpolate before rounding, including extrapolation beyond the endpoints. |
| 4. hue | Degrees | Preserve channel precedence on ties, neutral greys and wraparound at red. |
| 5. flatten | Composited hex text or error | Pass through hash-prefixed strings and preserve the exact rgba delimiter rules. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| color_parse | 777 | 32.50 | stop the uppercase hex range at E |
| color_hex | 310 | 39.83 | reduce the channel ceiling to 254 |
| color_mix | 2,072 | 30.83 | cap the red channel blend weight at one |
| color_hue | 4,364 | 39.27 | wrap only above 360 degrees |
| color_flatten | 1,834 | 36.56 | split the rgba fields on commas alone |

## Thirteenth milestone

[Formatting fixtures](../native/blood/formats.ts) use synthetic durations, paths, text and tasks.
The verifier calls the original exported functions without starting the app or accessing real
session data. Duration inputs are finite milliseconds within the JS safe integer range.
The preview comparison uses UTF-16 units so a cut inside an emoji preserves the exact JS output.
It also checks fractional and negative line limits and counts LF characters after the cap.

| Order and source | Comparison | Boundary to preserve |
| --- | --- | --- |
| 1. [formatSpanCompact](../src/renderer/lib/format.ts) | Countdown text | Floor elapsed seconds and omit zero secondary units. |
| 2. [formatPlayTime](../src/renderer/lib/format.ts) | Player clock | Round to seconds before carrying into minutes and unbounded hours. |
| 3. [basename and dirname](../src/renderer/lib/format.ts) | Both path components | Preserve repeated separators, bare names and roots without filesystem resolution. |
| 4. [headLines](../src/renderer/lib/format.ts) | Head and omitted line count | Apply the UTF-16 cap before the line limit. Count lines beyond the cap. |
| 5. [formatTodoMarkdown](../src/renderer/lib/transcript-format.ts) | Complete task list | Preserve phase order, status suffixes, blank lines and final whitespace trimming. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| compact_span | 279 | 48.69 | keep hours through the first full day |
| play_time | 282 | 46.78 | defer hour display until minute 61 |
| path_parts | 361 | 31.49 | drop the root marker for a single leading separator |
| head_lines | 293 | 56.12 | lower the preview cap to 19,999 UTF-16 units |
| todo_markdown | 242 | 32.68 | capitalize the completed checkbox marker |

## Fourteenth milestone

[Picture fixtures](../native/blood/pictures.ts) compare the pure geometry in
[pinch-view.ts](../src/renderer/lib/pinch-view.ts) using synthetic CSS pixel coordinates.
The comparison uses exact numeric outputs. It needs no images, touch events or running viewer.
The pilots share one implementation of scale limits and contained picture bounds.
After clamping, the fixtures deduplicate starting views and convert negative zero in the
starting coordinates to positive zero on both sides, matching JSON transport. A pinch below
one pixel returns that starting view unchanged. Results are compared without rounding.

| Order | Reference | What to compare |
| --- | --- | --- |
| 1 | `clampView` | Clamp scale to 1–8 and center a letterboxed axis until it can move. |
| 2 | `panView`, `panWithin` | Compare the new position and the remaining scroll delta at each edge. |
| 3 | `zoomView` | Anchor the picture under the pointer using the bounded zoom ratio. |
| 4 | `tapView` | Zoom a fitted picture around a tap and reset an enlarged picture. |
| 5 | `pinchView` | Follow the moving midpoint and ignore a starting spread under one pixel. |

| Entry | Matches | Single-line check (ms) | Edit in disposable copy |
| --- | ---: | ---: | --- |
| view_bounds | 1,120 | 36.76 | lower the maximum scale to 7 |
| view_pan | 1,620 | 42.04 | pass all motion to scrolling up to scale 1.25 |
| view_zoom | 4,860 | 27.27 | floor the starting scale at 1.25 in the ratio |
| view_tap | 1,028 | 32.49 | reduce the tap multiplier to 2 |
| view_pinch | 3,240 | 35.66 | ignore starting spreads of exactly one pixel too |

## Fifteenth milestone

[Input fixtures](../native/blood/input.ts) call the renderer helpers with synthetic data.
The Blood timings use one check after changing one line in a warmed scratch copy on macOS arm64.

| Track | Module and original functions | Matches | Incremental check (ms) | Scratch edit |
| --- | --- | ---: | ---: | --- |
| Blood | `query_clean` · [normalizeQuery](../src/renderer/lib/command-search.ts) | 600 | 36.23 | switch the leading separator to a backslash |
| Blood | `list_target` · [listboxTarget](../src/renderer/lib/listbox-nav.ts) | 992 | 48.74 | advance six rows on PageDown |
| Blood | `keyboard_room` · [keyboardInset and layoutKeyboardOpen](../src/renderer/lib/keyboard-inset.ts) | 1,600 | 58.70 | raise the layout loss threshold to 81 pixels |
| Blood | `code_fence` · [insideCodeFence](../src/renderer/lib/list-continue.ts) | 875 | 52.41 | allow at most two leading spaces |
| Rust | `layout` · [resourcesOf and executableOf](../scripts/verify-no-node.ts) | 144 | 129.98 | use Unicode lowercasing for the bundle suffix |

### Rust package layout

The [workspace crate](../native/momo/crates/package-probe/Cargo.toml) has no third-party
dependencies. The [parity fixtures](../native/blood/package-parity.ts) use separate
parents for case variants on case-insensitive volumes. They cover missing roots,
renamed bundles, resource entries that are files and both layouts. The original
macOS arm64 run produced 108 shell paths and 36 Windows-style executable paths.
Use the integration commands above to repeat the comparison.

In a fresh scratch copy of the manifest, lockfile and source with incremental compilation
enabled, the initial check took 238.22 ms and the first `cargo test --lib` took 449.57 ms.
After the single-line edit, the same commands took 129.98 ms and 460.88 ms respectively.
Each number is one wall-clock sample including Cargo startup, excluding admission wait.
The original standalone test included the TypeScript comparison.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 1 | 144 | 1 | 144 |
| Blood | 4 | 4,067 | 72 | 43,922 |

## Milestone 16

Run Blood first, then check the host queue before adding another Rust module.
Timings below measure a single edit in a warmed scratch copy on macOS arm64.

| Track | Module and original functions | Matches | Incremental check (ms) | Scratch edit |
| --- | --- | ---: | ---: | --- |
| Blood | chrome_layout · [chromeViewer and chromeLayout](../src/renderer/lib/chrome-layout.ts) | 32 | 48.88 | Windows caption width 138 to 140 |
| Blood | render_tail · [renderableTail](../src/renderer/lib/streaming-markdown.ts) | 1,320 | 26.08 | marker digit limit 9 to 8 |
| Blood | stream_fences · [openFenceStart and closed ranges](../src/renderer/lib/streaming-markdown.ts) | 1,084 | 70.34 | count LF as two units |
| Blood | stream_blocks · [segmentStreamingMarkdown](../src/renderer/lib/streaming-markdown.ts) | 2,569 | 29.10 | list indentation limit 3 to 2 |
| Blood | list_edit · [continueList](../src/renderer/lib/list-continue.ts) | 7,240 | 34.15 | increase ordered markers by two |

The streaming and composer pilots share the fence scanner and keep their different
rules for backticks in the opener's info string. Offsets count UTF-16 units. Tests
cover partial list markers, selection boundaries and display math. Blood 0.0.28
escapes a dollar sign by doubling it, so the literal `"$$$$"` matches two dollars.

After the fourth Blood push, 13 jobs were waiting for heavy checks. The fifth
pilot therefore used Blood. The next Rust utility moves to milestone 17.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 12,245 | 77 | 56,167 |

## Milestone 17

[Contract fixtures](../native/blood/contracts.ts) use synthetic inputs only. Shell
cases compare strings without executing commands.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | check_result · [githubConclusionPassed](../src/shared/github-checks.ts) | 398 | 40.01 | accept ok instead of success |
| Blood | shell_kind · [shellKindOf](../src/shared/shell-quote.ts) | 140 | 34.74 | change backslash byte 92 to 93 |
| Blood | shell_quote · [shellQuote](../src/shared/shell-quote.ts) | 1,026 | 42.48 | allow comma in place of hyphen |
| Blood | cpu_share · [machineCpuShare](../src/shared/machine-resources.ts) | 336 | 32.32 | treat zero as a known core count |
| Blood | preview_hours · [previewMemorySaverHours](../src/shared/preview-memory-saver.ts) | 688 | 32.75 | cap at 167 hours |

The Preview pilot accepts finite numbers and null for a missing value. CPU
samples use nullable rates and core counts. Shell inputs use valid Unicode
strings and an empty basename for the host default. No Windows host was run.

After the fourth push, 15 jobs were waiting for heavy checks. The fifth pilot
used Blood and the Rust utility moves to milestone 18.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,588 | 82 | 58,755 |

## Milestone 18

[Contract fixtures](../native/blood/contracts.ts) compare synthetic inputs only.
Terminal examples never start a shell or run a command.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | command_input · [commandInput](../src/shared/terminal-commands.ts) | 320 | 30.45 | strip LF instead of CR |
| Blood | command_order · [commandsFor](../src/shared/terminal-commands.ts) | 325 | 33.38 | invert folder match |
| Blood | command_rows · [parseTerminalCommands](../src/shared/terminal-commands.ts) | 104 | 58.45 | raise row limit to 201 |
| Blood | reply_pref · [parseReplyLanguagePref and isReplyLanguagePref](../src/shared/reply-language.ts) | 170 | 29.01 | invert choice match |
| Blood | ui_locale · [uiLanguageFromLocale, isUiLanguage and nextUiLanguage](../src/shared/ui-language.ts) | 108 | 33.20 | switch locale prefix to en |

Command order compares original row indices. The parser accepts arrays of rows
with string fields and represents missing folders as empty strings. It compares
labels and commands as UTF-16 units, including cuts through surrogate pairs.
Language fixtures supply strings. Locale and GitHub conclusion checks share
the lowercase mapping for the Kelvin sign.

After the fourth push, 15 jobs were waiting for heavy checks. The fifth pilot
used Blood and the Rust utility moves to milestone 19.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 1,027 | 87 | 59,782 |

## Milestone 19

[Preview fixtures](../native/blood/preview.ts) use synthetic data. They do not
start a browser, open a connection or dispatch input to a device.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | profile_name · [previewProfileName](../src/shared/preview-profiles.ts) | 510 | 26.84 | allow 41 code points |
| Blood | preview_zoom · [clampPreviewZoom](../src/shared/preview.ts) | 304 | 30.01 | raise minimum zoom to 0.6 |
| Blood | preview_host · [worktreeLocalhost and portAddress](../src/shared/preview.ts) | 624 | 34.20 | shorten slug cap to 47 |
| Blood | preview_keys · [keyInputs](../src/renderer/lib/preview-keyboard.ts) | 1,664 | 39.08 | change IME code to 228 |
| Blood | preview_text · [beforeInputInputs and compositionInputs](../src/renderer/lib/preview-keyboard.ts) | 640 | 32.38 | invert composition event check |

Profile inputs are strings. The zoom pilot uses null for a non-finite reading.
Address fixtures compare both the folder host and the full address, including
the bare localhost fallback. Key fixtures compare ordered modifiers, treating
an omitted list as empty. Single-unit shortcuts cover ASCII, uncased characters
and the Kelvin sign. General Unicode shortcut lowercasing remains unverified.
Each edit fixture compares the beforeinput decision and an independent
compositionend result for the same data.

At the start, 13 jobs were waiting for heavy checks and the SSD had 7.6 GiB
available. All five pilots used Blood. Rust work moves to milestone 20.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 3,742 | 92 | 63,524 |

## Milestone 20

[Terminal fixtures](../native/blood/terminal.ts) compare synthetic data with
the renderer's pure functions. They never open a terminal or send keystrokes.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | cell_width · [cellWidth](../src/renderer/lib/terminal-local-echo.ts) | 1,217 | 26.48 | move the narrow exception to U+303E |
| Blood | terminal_font · [clampFontScale and fontSizeFor](../src/renderer/lib/terminal-keys.ts) | 304 | 32.43 | change base font to 13 px |
| Blood | key_rank · [keysByUse](../src/renderer/lib/terminal-keys.ts) | 224 | 54.69 | reverse frequency order |
| Blood | terminal_shortcut · [optionWordMotion and zoomKey](../src/renderer/lib/terminal-keys.ts) | 2,240 | 33.36 | invert primary Ctrl condition |
| Blood | terminal_mods · [controlCharacter, isSingleKey and applyModifiers](../src/renderer/lib/terminal-keys.ts) | 1,124 | 31.33 | change lowercase Ctrl offset to 95 |

Cell width uses the leading Unicode scalar. Font samples represent a non-finite
percentage as null. Key counts are optional nonnegative integers in the order
of the TypeScript key bar. The ranking returns indices to distinguish ties.
Shortcut fixtures exercise both platforms and all 16 modifier combinations.
The Ctrl mapping uses the first UTF-16 unit after uppercasing. Tests include
every non-ASCII BMP character the reference maps to a control character,
alongside ASCII, emoji, escape sequences and multi-character input.

At the start, 12 jobs were waiting for heavy checks. The internal SSD had
6,948,128 KiB available. Rust work moves to milestone 21.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 5,109 | 97 | 68,633 |

## Milestone 21

[Terminal pane fixtures](../native/blood/panes.ts) enumerate every ordered binary
tree with one to four distinct panes in fixed leaf order, both split directions
at each branch, each possible focus and the empty layout. Empty strings stand
for missing IDs. A split has two ordered children. No terminal is opened.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | pane_list · [paneIds, focusedTerminal and unsplit](../src/renderer/lib/terminal-panes.ts) | 190 | 31.41 | invert leaf test |
| Blood | pane_pick · [pickTerminal](../src/renderer/lib/terminal-panes.ts) | 1,140 | 34.10 | invert replacement target |
| Blood | pane_split · [splitTerminal](../src/renderer/lib/terminal-panes.ts) | 2,202 | 30.22 | always split the focused pane |
| Blood | pane_rects · [paneRects](../src/renderer/lib/terminal-panes.ts) | 104 | 43.86 | require both stacking and downward split |
| Blood | pane_close · [closeTerminal](../src/renderer/lib/terminal-panes.ts) | 1,667 | 46.32 | use the focused subtree as its own sibling |

Selection, splitting and closing compare the complete resulting tree and focus.
Geometry compares each distinct tree once per stacking mode. Closing removes
both the named pane and unlisted panes. The first surviving pane in the original
sibling subtree takes priority when the focused pane disappears.

At the start, 11 jobs were waiting for heavy checks and the internal SSD had
5,891,756 KiB available. Rust work moves to milestone 22.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 5,303 | 102 | 73,936 |

## Milestone 22

[Meter fixtures](../native/blood/meter.ts) compare synthetic token readings and
costs with the renderer. They never read a session or contact a provider.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | context_view · [contextUsageView](../src/renderer/lib/context-usage.ts) | 665 | 52.04 | cap percent at 99 |
| Blood | context_tone · [contextTone](../src/renderer/lib/context-usage.ts) | 145 | 30.28 | warn at 84% of compaction threshold |
| Blood | token_rate · [reportedOutputTokens, turnMeterTokens and averageTokensPerSecond](../src/renderer/lib/turn-meter.ts) | 216 | 39.30 | include 100 ms readings |
| Blood | message_usage · [readMessageUsage](../src/renderer/lib/turn-meter.ts) | 1,536 | 36.67 | exclude known zero costs |
| Blood | usage_group · [summarizeMessagesUsage](../src/renderer/lib/turn-meter.ts) | 1,297 | 37.43 | use either price flag to mark partial costs |

Inputs use finite numeric readings. A missing breakdown uses a zero window
and null usage. A missing price uses a null total. Group comparisons cover
the empty group and ordered pairs of assistant and user messages. The group
pilot reuses message normalization and the generation time threshold.

At the start, eight jobs were waiting for heavy checks and the internal SSD
had 5,811,480 KiB available. Rust work moves to milestone 23.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 3,859 | 107 | 77,795 |

## Milestone 23

[Gauge fixtures](../native/blood/gauges.ts) use synthetic, in-memory limits and
reports. No account lookup or network request is involved.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | used_share · [usedShare](../src/renderer/lib/usage-windows.ts) | 320 | 39.84 | exclude the exact reset instant |
| Blood | tightest_limit · [tightestLimit](../src/renderer/lib/usage-reports.ts) | 217 | 32.66 | prefer last tie |
| Blood | active_report · [inUseReport](../src/renderer/lib/usage-reports.ts) | 1,536 | 30.55 | prefer inactive reports |
| Blood | gauge_identity · [gaugeColumn, gaugeKey and sameGauge](../src/renderer/lib/usage-windows.ts) | 1,296 | 52.27 | retain separator |
| Blood | account_windows · [accountWindows](../src/renderer/lib/usage-windows.ts) | 1,280 | 40.39 | keep three primary windows |

Gauge identity compares the decoded key tuple. Report selection returns the
original row index. The window selector accepts reported fractions without
reset times, short numeric hour/day spans or named windows, and ASCII model
tokens. It returns original indices after deduplication, ranking and model
matching. Reset and ratio calculations are exercised separately by used_share.

At the start, 11 jobs were waiting for heavy checks despite 14.4 GiB of free
SSD space. Rust work moves to milestone 24.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,649 | 112 | 82,444 |

## Milestone 24

[Label fixtures](../native/blood/labels.ts) use synthetic values and compare
translation keys and counts directly. Numeric spans use safe integer counts.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | window_name · [usageWindowName](../src/renderer/lib/usage-labels.ts) | 102 | 29.57 | require three bytes |
| Blood | limit_label · [usageLimitLabel](../src/renderer/lib/usage-labels.ts) | 1,120 | 34.11 | invert empty label guard |
| Blood | effort_options · [modelEffortOptions](../src/renderer/lib/thinking-label.ts) | 5,490 | 40.75 | require three options for auto |
| Blood | effort_held · [heldEffort and effortLabel](../src/renderer/lib/thinking-label.ts) | 119 | 32.39 | invert legacy off fallback |
| Blood | cost_kinds · [costKinds](../src/renderer/lib/spend.ts) | 405 | 43.08 | express positive byte offset as at least one |

Effort fixtures include every ordered triple drawn from known levels, two
custom names, auto and the empty string for both backend modes. Cost fixtures
distinguish absent and empty billing tables and keep reported splits intact.
No provider account, billing service or stored preferences are accessed.

At the start, 11 jobs were waiting for heavy checks and the internal SSD had
13,873,336 KiB available. Rust work moves to milestone 25.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 7,236 | 117 | 89,680 |

## Milestone 25

[Timing fixtures](../native/blood/timing.ts) use synthetic timestamps and
nonnegative integer retry counts. No timers or network requests are started.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | poll_delay · [backoff](../src/renderer/lib/github-freshness.ts), [usagePollDelay](../src/renderer/lib/usage-reports.ts) | 16 | 27.73 | triple the delay |
| Blood | read_due · [shouldReread](../src/renderer/lib/github-freshness.ts) | 261 | 28.97 | exclude exactly one minute |
| Blood | read_result · [afterSuccess and afterFailure](../src/renderer/lib/github-freshness.ts) | 1,044 | 39.84 | count two failures |
| Blood | item_activity · [activityAt](../src/shared/item-activity.ts) | 384 | 29.71 | include the deadline in snooze |
| Blood | item_attention · [itemsNeedingYou](../src/shared/bots.ts) | 576 | 34.18 | invert session filter |

Blood receives parsed millisecond values. TypeScript handles ISO date parsing
and GitHub pause message extraction. The item filter returns row indices in
input order, distinguishing all sessions from the empty session ID.

At the start, 15 jobs were waiting for heavy checks and the internal SSD had
12,287,320 KiB available. Rust work moves to milestone 26.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,281 | 122 | 91,961 |

## Milestone 26

[Answer fixtures](../native/blood/answers.ts) represent the TypeScript answer
union as picks and written text. They use synthetic questions only.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | answer_words · [answerWords](../src/renderer/components/bots/items/item-model.ts) | 56 | 35.61 | invert empty label check |
| Blood | answer_toggle · [togglePick](../src/renderer/components/bots/items/item-model.ts) | 448 | 32.14 | invert new option guard |
| Blood | answer_write · [writeAnswer](../src/renderer/components/bots/items/item-model.ts) | 896 | 39.86 | require both retention conditions |
| Blood | answer_recommend · [withRecommendations](../src/renderer/components/bots/items/item-model.ts) | 784 | 47.83 | allow index at length |
| Blood | answer_summary · [answerProgress and answersText](../src/renderer/components/bots/items/item-model.ts) | 843 | 33.98 | require three questions for labels |

Recommendation cases cover one decision at a time with nonnegative indices
or no recommendation. TypeScript prepares plain question labels. Progress
counts every nonempty answer, while the comment includes only answers with
a matching question. No comments are sent.

At the start, 18 jobs were waiting for heavy checks and the internal SSD had
11,944,540 KiB available. Rust work moves to milestone 27.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 3,027 | 127 | 94,988 |

## Milestone 27

[Board fixtures](../native/blood/board.ts) use synthetic rows and a fixed clock.
Missing worker state and stage are optional fields.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | board_work · [boardWork](../src/renderer/components/bots/items/item-status.ts) | 126 | 41.44 | invert review stage guard |
| Blood | board_group · [itemGroup](../src/renderer/components/bots/items/item-status.ts) | 168 | 36.42 | require snooze and queue together |
| Blood | board_caption · [displayStatus, statusName and itemReason](../src/renderer/components/bots/items/item-status.ts) | 168 | 31.39 | force snooze when computing reasons |
| Blood | home_rank · [homeItemRank](../src/renderer/components/bots/bot-home-order.ts) | 280 | 26.09 | space groups four ranks apart |
| Blood | home_order · [homeItemOrder](../src/renderer/components/bots/bot-home-order.ts) | 1,261 | 35.00 | reverse wake order |

The caption pilot compares translation keys. An absent rank encodes positive
infinity for unknown or canceled statuses. Ordering takes parsed timestamps,
returns original indices and compares tied IDs in UTF-16 order.

At the start, 16 jobs were waiting for heavy checks and the internal SSD had
12,331,484 KiB available. Rust work moves to milestone 28.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,003 | 132 | 96,991 |

## Milestone 28

[History fixtures](../native/blood/history.ts) use synthetic events, evidence,
item IDs and worker links. No sessions are opened or changed.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | item_event · [isCommentEvent and isReopen](../src/renderer/components/bots/items/item-model.ts) | 1,200 | 32.22 | invert destination status check |
| Blood | others_last · [othersLast](../src/shared/item-activity.ts) | 1,111 | 53.42 | reverse ID comparison |
| Blood | review_result · [reviewPassed](../src/shared/bots.ts) | 1,468 | 36.22 | read checks instead of reviews |
| Blood | item_step · [stepFrom](../src/renderer/components/bots/items/item-model.ts) | 850 | 40.13 | swap direction |
| Blood | linked_workers · [linkedWorkerIndex](../src/shared/bots.ts) | 1,296 | 123.72 | invert same-device shortcut |

The worker pilot resolves one reference at a time and returns original indices.
Tests cover duplicate tab IDs, shared paths, missing holders and local fallback.
Review evidence uses source and status in original order.

At the start, 16 jobs were waiting for heavy checks and the internal SSD had
11,277,516 KiB available. Rust work moves to milestone 29.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 5,925 | 137 | 102,916 |

## Milestone 29

[Mention fixtures](../native/blood/mentions.ts) use synthetic room text and
carets at Unicode scalar boundaries. TypeScript supplies the word character
classification of each UTF-16 unit and lowercase search strings.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | mention_query · [mentionAt](../src/renderer/components/bots/rooms/room-mentions.ts) | 520 | 46.05 | stop at CR instead of LF |
| Blood | mention_options · [mentionOptions](../src/renderer/components/bots/rooms/room-mentions.ts) | 208 | 30.48 | require three members |
| Blood | mention_replace · [withMention](../src/renderer/components/bots/rooms/room-mentions.ts) | 896 | 34.93 | remove underscore instead of space |
| Blood | mention_put · [putMention](../src/renderer/components/bots/rooms/room-mentions.ts) | 364 | 30.60 | invert whitespace guard |
| Blood | mention_prose · [spokenText](../src/renderer/components/bots/rooms/room-mentions.ts) | 530 | 36.42 | allow a longer closing run |

Options distinguish bot IDs from localized everyone aliases. The editing
pilots compare both text and UTF-16 caret positions. Code masking reuses
the streaming fence scanner and preserves UTF-16 offsets.

At the start, 18 jobs were waiting for heavy checks and the internal SSD had
10,629,604 KiB available. Rust work moves to milestone 30.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,518 | 142 | 105,434 |

## Milestone 30

[Room fixtures](../native/blood/rooms.ts) use synthetic devices and members.
Local targets omit the device field, including when given an empty device ID.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | room_lookup · [roomKey, roomByKey and toRoom](../src/renderer/lib/rooms.ts) | 110 | 69.48 | invert key matching |
| Blood | room_unread · [roomUnread](../src/renderer/lib/rooms.ts) | 132 | 44.00 | exclude equality from early return |
| Blood | room_hold · [holdsBot](../src/renderer/lib/rooms.ts) | 585 | 46.46 | invert device match |
| Blood | room_roster · [roomBots and roomMembers](../src/renderer/lib/rooms.ts) | 325 | 52.78 | invert live ID match |
| Blood | room_mode · [shownReplyMode](../src/renderer/components/bots/rooms/reply-modes.ts) | 765 | 48.48 | invert leader prefix guard |

Membership follows the first saved entry for an ID. The roster pilot compares
live bot indices and displayed rows separately, including members known only
from a saved roster. Reply modes cover missing leaders and empty groups.

At the start, 17 jobs were waiting for heavy checks and the internal SSD had
9,846,128 KiB available. Rust work moves to milestone 31.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 1,917 | 147 | 107,351 |

## Milestone 31

[Tab fixtures](../native/blood/tabs.ts) use synthetic page and session records.
ID cases include every ASCII byte, device separators and multibyte text.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | page_id · [pageTabId](../src/renderer/lib/page-tab-memory.ts) | 270 | 66.16 | change punctuation exemption |
| Blood | tab_visibility · [opensOffStrip and restoredOnStrip](../src/renderer/lib/tab-snapshot.ts) | 216 | 59.56 | invert hidden guard |
| Blood | tab_accounts · [activeAccounts](../src/renderer/lib/tab-accounts.ts) | 1,639 | 81.53 | invert active filter |
| Blood | session_keys · [tabSessionKeys](../src/renderer/stores/tabs.ts) | 315 | 47.94 | skip the pending path |
| Blood | strip_merge · [mergeStrip](../src/renderer/stores/page-tabs.ts) | 2,604 | 36.60 | shift the session index |

TypeScript normalizes candidate paths and validates native ID fallbacks.
Blood selects the current, pending or fallback path and assembles the keys.
Strip cases supply session keys, including collisions, and compare the final
ID order after missing tabs and repeated saved entries.

At the start, 16 jobs were waiting for heavy checks and the internal SSD had
9,524,780 KiB available. Rust work moves to milestone 32.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 5,044 | 152 | 112,395 |

## Milestone 32

[Sidebar fixtures](../native/blood/sidebar.ts) apply changes to synthetic
preferences in memory. Each membership case checks all three list fields.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | side_membership · [sidebarPatch · pins and hidden agents](../src/shared/sidebar-prefs.ts) | 310 | 32.21 | invert membership check |
| Blood | side_order · [sidebarPatch · set-group-order](../src/shared/sidebar-prefs.ts) | 1,085 | 39.51 | combine exclusions with AND |
| Blood | side_archive · [sidebarPatch · set-sessions-archived](../src/shared/sidebar-prefs.ts) | 2,170 | 35.08 | swap archive and restore |
| Blood | side_rail · [sidebarPatch · set-rail-pin](../src/shared/sidebar-prefs.ts) | 9,216 | 42.37 | require an existing matching pin |
| Blood | side_sessions · [sidebarPatch · set-session-order](../src/shared/sidebar-prefs.ts) | 83 | 34.86 | retain 499 sessions |

Rail cases exercise every subset of the nine pins, each target and both
requested states. Session order uses validated preferences with nonnumeric
list keys in insertion order. The 300-list cap applies before removing an
empty replacement, and each changed list keeps up to 500 distinct paths.

At the start, 14 jobs were waiting for heavy checks and the internal SSD had
8,560,020 KiB available. Rust work moves to milestone 33.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 12,864 | 157 | 125,259 |

## Milestone 33

[Preference fixtures](../native/blood/preferences.ts) compare ordered entries
for synthetic nonnumeric keys. A null result denotes an omitted patch field.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | side_alias · [set-group-alias](../src/shared/sidebar-prefs.ts) | 128 | 40.38 | invert key match |
| Blood | side_rename · [rename-project-group](../src/shared/sidebar-prefs.ts) | 192 | 37.74 | invert source match |
| Blood | side_entry · [set-entry](../src/shared/sidebar-prefs.ts) | 652 | 36.84 | lower entry cap |
| Blood | workspace_touch · [touch-workspace](../src/shared/sidebar-prefs.ts) | 168 | 44.65 | advance two ticks |
| Blood | workspace_remove · [withoutWorkspaceLastUsed](../src/shared/sidebar-prefs.ts) | 96 | 33.07 | allow zero timestamps |

Workspace fixtures use safe integer timestamps and compare exact paths and
ASCII case variants. They cover tied timestamps, the 100-workspace cap and
removing multiple spellings while ignoring invalid entries.

At the start, 14 jobs were waiting for heavy checks and the internal SSD had
8,560,020 KiB available. Rust work moves to milestone 34.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 1,236 | 162 | 126,495 |

## Milestone 34

[Folder fixtures](../native/blood/folders.ts) use synthetic strings only.
No filesystem lookup or ownership check is involved.

| Track | Pilot and reference | TS matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| Blood | drive_path · [isWindowsDrivePath](../src/shared/session-path-match.ts) | 80 | 49.36 | change drive delimiter |
| Blood | legacy_roots · [managedBotRoots and chatWorkspaces](../src/shared/momo-paths.ts) | 288 | 40.29 | extend separator |
| Blood | bot_folder · [isDefaultBotFolder](../src/shared/momo-paths.ts) | 240 | 26.52 | raise minimum depth |
| Blood | session_path · [normalizeSessionPathKey](../src/shared/session-path-match.ts) | 298 | 37.14 | keep share in tail |
| Blood | chat_workspace · [isChatWorkspace](../src/shared/momo-paths.ts) | 290 | 26.89 | invert key match |

The session key pilot checks both host modes. The chat comparison uses the
running host's default. Windows case folding covers ASCII letters only.
Unicode case mappings and native Windows execution remain unverified.

At the start, 11 jobs were waiting for heavy checks and the internal SSD had
5,901,928 KiB available. Rust work moves to milestone 35.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 1,196 | 167 | 127,691 |

## Milestone 35

[Session catalog fixtures](../native/blood/deltas.ts) compare synthetic data with
[session-list-delta.ts](../src/shared/session-list-delta.ts). Version inputs
cover decimal counters, missing fields, extra components and distinct epochs.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| catalog_version | olderSessionListVersion | 676 | 39.22 | accept equal counters |
| catalog_order | compareSessionRows | 1,600 | 27.25 | reverse time order |
| catalog_index | indexSessionRows eligibility | 1,642 | 28.27 | skip first ordering check |
| catalog_diff | diffSessionList | 1,156 | 37.49 | invert title equality |
| catalog_apply | applySessionListDelta | 1,224 | 31.02 | exclude first set row after removal |

TypeScript parses timestamps. The index pilot checks eligibility for typed
rows. Diff inputs have unique paths and vary only title and modification time
per path. Apply compares full-rebuild row indices, including repeated writes
and removals. It does not implement the indexed merge optimization.

Ten heavy jobs were waiting at startup with 7.8 GiB free. The Rust integration
candidate still needs macOS and Windows checks before handoff for dev.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 6,298 | 172 | 133,989 |

## Milestone 36

[Summary fixtures](../native/blood/summaries.ts) exercise
[session-summary.ts](../src/shared/session-summary.ts) with synthetic rows only.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| summary_key | unsavedSessionKey and isUnsavedSession | 70 | 25.58 | change prefix |
| summary_hosted | hostedSummaries | 281 | 104.60 | invert unsaved filter |
| summary_failure | failureOf and isSessionDown | 120 | 30.42 | mark ready as down |
| summary_agent | summaryAgentSnapshot | 972 | 64.30 | shift last update |
| summary_apply | applySummaryChange | 2,960 | 36.33 | invert base check |

The apply pilot reuses catalog_version for full snapshots. It compares the
result version and ordered path/tab ID pairs. A mismatched delta returns null.
The agent fixtures cover absent, empty and populated optional strings.
Eleven heavy jobs were waiting with 7.5 GiB free at startup. Rust and Windows
validation remain pending for the first integration candidate.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,403 | 177 | 138,392 |

## Milestone 37

[Bot ownership fixtures](../native/blood/owners.ts) compare synthetic paths
with [bot-row-owners.ts](../src/shared/bot-row-owners.ts) in both host modes.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| owner_root | inBotRoot | 1,386 | 70.27 | invert exact root match |
| owner_alias | replacementChat | 1,568 | 131.41 | invert exact alias lookup |
| owner_registered | registeredBotPath | 1,568 | 24.14 | invert chat home fallback |
| owner_index | botRowOwners and folder lookups | 1,610 | 58.71 | invert home presence |
| owner_folder | botFolderOf and orphanBotRow | 1,960 | 34.11 | allow managed root as ancestor |

The index preserves registered chat ownership when a competing alias names
the same path. The folder pilot checks file and view matches before walking
managed ancestors. Custom folders match only the exact working directory.
TypeScript classifies native session IDs. Windows case folding covers ASCII
in these fixtures. No live registry or host filesystem is consulted.

Ten heavy jobs were queued on resumption. Rust checks remain pending.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 8,092 | 182 | 146,484 |

## Milestone 38

[Profile fixtures](../native/blood/scopes.ts) use synthetic folders and worktrees.
Folder containment resolves parent segments while session keys preserve them.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| scope_within | [isPathWithin](../src/shared/session-path-match.ts) | 2,156 | 35.52 | invert normalized equality |
| scope_foreign | [inForeignProject](../src/shared/sidebar-projects.ts) | 1,610 | 57.53 | invert empty cwd guard |
| scope_tab | tabInForeignProject | 3,430 | 54.79 | ignore bound checkout |
| scope_projects | profileScopedProjects | 160 | 187.93 | reverse key membership |
| scope_sessions | profileScopedSessions | 160 | 34.08 | reverse session membership |

Project rows match exact normalized keys. Sessions also match descendants
and worktree mappings. The list pilots compare retained indices and the
TypeScript decision to reuse the input. The host mode follows the verifier
platform. Windows paths use ASCII case folding. These pilots do not read
profile settings or change the app's filtering.

Rust checks were deferred with ten heavy jobs queued and 4.8 GiB free at startup.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 7,516 | 187 | 154,000 |

## Milestone 39

[Formatting fixtures](../native/blood/formats.ts) compare pure helpers in
[format.ts](../src/renderer/lib/format.ts). The query and model pilots share
whitespace collapsing with one_line while keeping their own trimming rules.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| one_line | oneLine | 710 | 97.16 | invert gap guard |
| html_escape | escapeHtml | 755 | 23.60 | change ampersand entity |
| regex_escape | escapeRegExp | 755 | 27.96 | omit question mark |
| short_path | shortenPath | 1,040 | 31.35 | lower truncation threshold |
| byte_size | formatBytes | 259 | 30.12 | delay the first KB value |

The path pilot compares UTF-16 units even when a cut splits a surrogate
pair. Byte counts are nonnegative safe integers. They include exact half
tenths and neighbors of the KB, MB and GB display thresholds.

Eight heavy jobs were waiting with 14 GiB free at startup. Rust checks remain pending.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 3,519 | 192 | 157,519 |

## Milestone 40

[Time fixtures](../native/blood/formats.ts) compare translation keys and
named arguments from [format.ts](../src/renderer/lib/format.ts) before
localization. The compact and localized span pilots share whole seconds.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| time_span | formatSpan | 279 | 27.40 | lower day threshold |
| time_elapsed | formatElapsed | 279 | 30.98 | extend minutes through one hour |
| time_duration | formatDuration | 2,056 | 32.65 | shift second rounding boundary |
| time_between | durationBetween | 1,128 | 31.31 | reverse interval endpoints |
| time_ago | formatAgo | 1,132 | 32.66 | keep an exact week relative |

Inputs use finite millisecond values and explicit endpoints. TypeScript
retains ISO parsing, clock access and localized calendar rendering. The
relative-time pilot signals the calendar fallback with null and preserves
the empty label for a missing timestamp. The duration cases probe every
half-tenth boundary from 1.05 to 59.95 seconds and both adjacent sides.

Seven jobs were waiting for the heavy slot at startup with 14 GiB free.
Rust checks remain pending.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,874 | 197 | 162,393 |

## Milestone 41

[Numeric fixtures](../native/blood/formats.ts) compare JavaScript fixed-point
rounding and [format.ts](../src/renderer/lib/format.ts) with Blood. Inputs
to the fixed-point helper are finite, at most 10^12 in absolute value, with
zero to four decimal places. The time duration pilot now uses the same helper.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| decimal_fixed | Number.toFixed | 795 | 32.55 | change decimal factor |
| decimal_percent | formatPercent | 800 | 44.96 | force zero digits |
| decimal_cost | formatCost | 800 | 34.81 | include exact threshold |
| decimal_price | formatPricePerMillion | 159 | 150.03 | lower whole-dollar cutoff |
| decimal_tokens | formatTokens | 416 | 31.84 | exclude exactly one million |

Fixtures include null values for optional amounts, both signs, values near
rounding boundaries and both token display modes. Token units are selected
before rounding. This comparison does not cover non-finite inputs.

The write volume was reserved with three heavy checks waiting at startup
and 13 GiB free. Rust checks remain pending.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,970 | 202 | 165,363 |

## Milestone 42

[Search fixtures](../native/blood/search.ts) compare command matching with
[command-search.ts](../src/renderer/lib/command-search.ts) and
[fuzzy-score.ts](../src/renderer/lib/fuzzy-score.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| search_fuzzy | fuzzyScore | 1,620 | 46.96 | increase consecutive bonus |
| search_initials | hangulInitials | 11,286 | 38.19 | enlarge initial block |
| search_jamo | decomposeHangul | 11,286 | 37.36 | shift vowel indexing |
| search_tier | matchTier | 1,620 | 28.58 | reduce exact tier |
| search_command | matchCommand | 1,952 | 44.70 | allow fuzzy descriptions |

The decomposition and initial fixtures each cover all 11,172 modern Hangul
syllables and 51 compatibility jamo. Inputs are NFC with ASCII case folding.
The pilots do not normalize decomposed Unicode or implement general Unicode
case folding. Scoring counts UTF-16 units. These comparisons stop before
ranking and command execution.

Eleven heavy jobs were waiting at startup with 13 GiB free. Rust checks
remain pending.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 27,764 | 207 | 193,127 |

## Milestone 43

[Chord fixtures](../native/blood/chords.ts) compare pure keyboard shortcut
helpers in [keymap.ts](../src/renderer/lib/keymap.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| chord_parse | parseChord | 2,957 | 46.06 | exclude F12 |
| chord_serialize | serializeChord | 1,424 | 29.24 | invert Option flag |
| chord_platform | platformChord | 5,914 | 33.70 | keep Command on Windows |
| chord_format | formatChord | 5,914 | 36.21 | rename Win modifier |
| chord_shortcut | formatShortcut | 5,928 | 30.08 | invert duplicate check |

Fixtures exercise all 16 modifier masks, textual aliases, glyphs, function
key bounds, literal separators and invalid labels. Windows defaults map
Command to Control before deduplication, while a literal Command binding
displays Win. Both platforms are parameters here. These checks exclude OS
event delivery, malformed UTF-16 and inherited object property names.

Eight heavy jobs were waiting with 13 GiB free at startup. Rust checks
remain pending.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 22,137 | 212 | 215,264 |

## Milestone 44

[Binding fixtures](../native/blood/bindings.ts) compare keymap resolution
with [keymap.ts](../src/renderer/lib/keymap.ts) using explicit platform arguments.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| binding_defaults | platformDefaults | 146 | 42.50 | invert mapped key membership |
| binding_primary | actionKbd | 570 | 70.88 | invert override presence |
| binding_reserved | reservedChords and reservedChordsForGroup | 6 | 37.84 | reverse Mac-only exclusion |
| binding_compile | compileKeymap | 1,024 | 142.50 | apply user bindings first |
| binding_conflicts | detectConflicts | 512 | 36.56 | ignore collisions between two actions |

The first three pilots use the current registry and synthetic overrides.
Compilation and conflicts use three distinct action IDs with synthetic
defaults and string arrays. Both preserve insertion order and skip defaults
replaced by nonempty overrides, including invalid chords. Conflicts use
the real reservation table. No preferences are written and no native
keyboard events are dispatched. Windows hardware checks remain pending.

Seven heavy jobs were waiting at startup with about 13 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,258 | 217 | 217,522 |

## Milestone 45

[Keyboard fixtures](../native/blood/keystrokes.ts) use synthetic events to compare
[hardware detection](../src/renderer/lib/hardware-keyboard.ts),
[IME handling](../src/renderer/lib/ime.ts) and [keymap helpers](../src/renderer/lib/keymap.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| key_hardware | isHardwareKey | 2,208 | 29.80 | reject two-digit function keys |
| key_newline | noteHardwareKey and composerEnterNewline | 772 | 29.94 | invert touch send preference |
| key_ime | isImeKeyEvent | 2,808 | 27.32 | include the 40 ms boundary |
| key_escape | onEscape | 2,808 | 30.39 | reverse IME ownership |
| key_chord | eventToChord and chordFromEvent | 5,487 | 42.72 | exclude physical KeyZ |

All 16 modifier masks are covered. Hardware detection accepts one or two
function-key digits, while chord conversion recognizes only F1 through F12.
The IME fixtures check native event precedence, legacy code 229 and the
40 ms Enter cutoff. Escape comparisons include callback order. Fixtures
reset the reference clock and keyboard state in the verifier process.
They exclude live OS events, actual IME candidate windows, malformed UTF-16
and inherited object property names.

Five heavy jobs were waiting at startup with about 13 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 14,083 | 222 | 231,605 |

## Milestone 46

[Layout fixtures](../native/blood/layouts.ts) compare remembered split operations
with [split-layout.ts](../src/shared/split-layout.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| split_without | withoutSplitTab | 1,008 | 35.92 | retain only the removed tab |
| split_owner | rememberedSplitOf | 281 | 40.71 | reverse tab membership |
| split_forget | forgetSplitTab | 281 | 60.30 | remove from unrelated splits |
| split_remember | rememberSplit | 351 | 35.70 | ignore previous tab owners |
| split_recall | recallSplit | 281 | 31.75 | keep only the recalled slot |

Fixtures use valid binary splits of two to eight panes, including several
views of one session. They exercise empty storage, missing tabs, replacement
and transfers from three previous splits. Comparisons include the full
tree, ratios and order. They exclude malformed persisted data, object
identity, disk I/O and window rendering.

Five heavy jobs were waiting at startup with 12.5 GB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,202 | 227 | 233,807 |

## Milestone 47

[Usage fixtures](../native/blood/usage.ts) compare sorting and refresh state
decisions with [usage-overview.ts](../src/shared/usage-overview.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| usage_sort | isUsageSort and nextUsageSort | 100 | 28.04 | change name branch to usage |
| usage_failure | refreshFailureCode | 304 | 30.36 | retain separator in detail |
| usage_permanent | isPermanentRefreshFailure | 304 | 22.47 | change case of no_quota |
| usage_suppress | isSuppressedTransientFailure | 2,156 | 50.16 | invert permanent failure test |
| usage_attention | usageNeedsAttention | 2,156 | 37.82 | ignore expired sign-in |

The sort cases cover records with string or missing fields. Refresh fixtures
use synthetic messages and all five entry states across seven measurement
patterns, including zero usage and status-only windows. They do not read
accounts, refresh providers or exercise native notifications.

Five heavy jobs were waiting at startup with 11.9 GB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 5,020 | 232 | 238,827 |

## Milestone 48

[Overview fixtures](../native/blood/overview.ts) compare usage display helpers
with [usage-display.ts](../src/renderer/components/usage/usage-display.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| overview_percent | percentText | 607 | 28.55 | change percentage factor |
| overview_reset | resetCompact | 121 | 31.09 | retain expired countdown |
| overview_pools | windowPools | 442 | 32.89 | invert group equality |
| overview_gemini | geminiPool | 1,326 | 33.06 | reverse measured fallback |
| overview_compact | compactWindows after geminiPool | 1,326 | 29.16 | prefer daily over weekly |

Synthetic fixtures compare finite shares near rounding boundaries, reset
times around unit changes, and ordered window IDs across three backends.
Group matching uses ASCII case folding. The cases distinguish unnamed
pools from empty group names and status-only windows from zero usage.
No live accounts, provider requests or native surfaces are involved.

Five heavy jobs were waiting at startup with 11.7 GB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 3,822 | 237 | 242,649 |

## Milestone 49

[Overview](../native/blood/overview.ts) and [time](../native/blood/formats.ts)
fixtures compare usage translation requests with
[usage-display.ts](../src/renderer/components/usage/usage-display.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| display_status | refreshFailedKey | 495 | 24.28 | miss OMP updates |
| display_reason | failureText | 1,485 | 36.09 | alter versioned update key |
| display_period | windowLengthLabel | 240 | 27.76 | swap model fallback |
| display_group | windowLabel | 6,720 | 30.29 | invert group presence |
| display_reset | resetText | 1,124 | 29.63 | delay resetting at equality |

Fixtures check translation keys and arguments, raw fallback messages,
provider labels and time boundaries. Period requests use an @ prefix
to distinguish them from literal labels. Failure inputs exclude inherited
object property names. These comparisons do not check rendered translations,
live provider responses or native UI.

Five heavy jobs were waiting at startup with 11.5 GB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 10,064 | 242 | 252,713 |

## Milestone 50

[Question fixtures](../native/blood/questions.ts) compare synthetic history rows
with [question-history.ts](../src/renderer/lib/question-history.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| question_split | splitAnswer | 1,701 | 33.74 | retain delimiter space before trimming |
| question_answer | historyAnswer | 2,952 | 30.21 | swap access and approval labels |
| question_title | historyQuestion | 606 | 34.84 | misidentify legacy tool alias |
| question_detail | readEnded | 488 | 34.70 | skip the next heading |
| question_merge | mergeHistory | 896 | 33.39 | reverse time ordering |

The answer cases cover comma-bearing labels, duplicate choices, repeated
headings, multiline text and all five outcomes. TypeScript supplies normalized
headings via questionLine. Translation requests use a fixture translator.
Merge comparisons project keys, timestamps, device attribution and the
pagination flag. They use nonnegative limits and lowercase ASCII keys for
equal-time ordering, without live device reads or locale-specific collation.

Five heavy jobs were waiting at startup with 11.4 GB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 6,643 | 247 | 259,356 |

## Milestone 51

[Review note fixtures](../native/blood/notes.ts) compare synthetic comments
against [review-notes.ts](../src/renderer/lib/review-notes.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| note_escape | escapeNoteBody | 1,728 | 35.37 | change carriage return replacement |
| note_quote | quoteExcerpt | 648 | 36.36 | keep nine lines intact |
| note_file | formatFileNote | 1,296 | 37.21 | assign file scope to unnumbered text |
| note_label | noteLabel | 204 | 49.11 | invert title fallback |
| note_preview | previewPageLines | 192 | 47.19 | reverse pin order |

Cases include mixed line endings, the eight-line excerpt boundary, file
scope versus unnumbered passages, and unique pins supplied out of order.
The translator emits keys and argument values. Preview fixtures use opaque
image markers, comparing attachment order and numbering after prior images.
They do not read files, capture pages or check localized output.

Two jobs were waiting for heavy admission at startup with 11.2 GB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,068 | 252 | 263,424 |

## Milestone 52

[Terminal configuration fixtures](../native/blood/termfiles.ts) use synthetic
inputs for [terminal import](../src/renderer/lib/terminal-import.ts) and
[appearance](../src/renderer/lib/terminal-appearance.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| config_hex | normalizeHex | 4,161 | 27.12 | invert hash detection |
| config_ghostty | parseGhosttyConfig | 440 | 33.84 | disable single quotes |
| config_kitty | parseKittyConfig | 490 | 27.38 | exclude underscore from keys |
| config_source | sourceOf | 470 | 34.95 | ignore single-character keys |
| config_palette | withPalette | 820 | 30.76 | fall back to background for cursor |

The color cases include all 4,096 three-digit RGB combinations as strings.
Parser comparisons preserve entry order and duplicates. Source selection
uses synthetic filenames and contents, without reading settings or parsing
Warp YAML. Palette comparisons project 16 ordered ANSI slots, background,
foreground, cursor, cursor accent and selection background. No live terminal
or device storage is involved.

One job was waiting for the write volume at startup with 10.0 GB free.
The queue grew to two before implementation.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 6,381 | 257 | 269,805 |

## Milestone 53

[Memory history fixtures](../native/blood/memlines.ts) compare synthetic line
edits with [memory-lines.ts](../src/renderer/components/bots/memory-lines.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| memory_tidy | lastTidy | 781 | 44.09 | select chat instead of tidy |
| memory_changes | rowLineChanges | 320 | 34.51 | drop last anchor |
| memory_superseded | superseded | 152 | 37.07 | check later additions |
| memory_line | undoMemoryLine | 2,888 | 32.13 | insert before anchor |
| memory_row | undoMemoryRow | 2,617 | 32.00 | reverse undo phases |

The lookup compares row indices for all five author kinds through four rows.
Change comparisons use null for absent anchors on additions. Undo examples
cover missing and repeated anchors, chained restorations, subsequent edits,
blank lines and trailing newlines. All examples operate on synthetic strings
and rows. They never read or write bot memory or exercise persistence.

Two heavy jobs were waiting at startup with 9.7 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 6,758 | 262 | 276,563 |

## Milestone 54

[Chain editor fixtures](../native/blood/chains.ts) compare pure edits with
[fallback-chains.ts](../src/renderer/components/settings/fallback-chains.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| chain_selector | selectorKind | 444 | 45.71 | reject single-letter providers |
| chain_move | moveEntry | 1,108 | 48.86 | disallow moving to first position |
| chain_remove | removeEntry | 554 | 44.33 | keep only selected index |
| chain_put | withChain | 1,218 | 34.51 | exclude ten-digit indices |
| chain_unset | withoutChain and serializeChains | 406 | 39.37 | retain only deleted key |

The editor cases cover adjacent moves, duplicate entries, nested model
identifiers and partial wildcards. Record edits take ordered entries with
opaque JSON values. Cases include numeric keys at the array-index boundary
and unknown values on untouched keys. An absent setting projects to null,
distinct from a remaining key with an empty list. No settings are read or
written and no model requests or runtime retry decisions are exercised.

One of two heavy slots was in use at startup with no queue and 8.6 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 3,730 | 267 | 280,293 |

## Milestone 55

[Family fixtures](../native/blood/families.ts) compare sidebar state and
counts with [sidebar-family.ts](../src/renderer/components/layout/sidebar/sidebar-family.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| family_status | openedChildStatus | 32 | 28.29 | invert waiting flag |
| family_agent | subagentFamilyState and isFoldedSubagent | 54 | 51.34 | change stale casing |
| family_shown | isShownOpened after openedChildStatus | 96 | 109.32 | require both conditions |
| family_counts | familyCounts | 3,816 | 51.52 | count folded instead of visible agents |
| family_chip | familyChipCounts and hasFamilyChip | 1,300 | 32.95 | invert hidden preference |

Cases cover all 32 combinations of child facts, held and unheld tabs,
folded agents, unknown statuses, repeated states and hidden rosters.
Chip cases vary child status separately from display state and check both
counts and visibility. These are synthetic records without live sessions
or rendering.

One of two heavy slots was in use with five jobs waiting and 7.5 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 5,298 | 272 | 285,591 |

## Milestone 56

[Bot list fixtures](../native/blood/botlist.ts) compare synthetic rosters
against [bot-view.ts](../src/renderer/components/bots/bot-view.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| bot_drag | reorderKeys | 1,188 | 34.69 | skip all rows except the dragged row |
| bot_keep | keepUnshownOrder | 1,120 | 55.74 | require both key forms |
| bot_faces | foldedFaces | 544 | 59.14 | require both failure and attention |
| bot_sort | sortBots | 816 | 70.96 | reverse recency |
| bot_name | freeBotName | 1,024 | 67.82 | start suffixes at three |

Cases include matching IDs on different devices, legacy bare IDs, hidden
and paused bots, equal priorities, all four sort modes and gaps in numbered
names. TypeScript supplies device keys, parsed dates, locale comparison ranks
and lowercased names. The pilot uses synthetic bots with valid timestamps
and never reads live sessions or writes preferences.

One of two heavy slots was in use with 14 jobs waiting and 7.2 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,692 | 277 | 290,283 |

## Milestone 57

[Worker fixtures](../native/blood/workers.ts) compare the display helpers
in [bot-view.ts](../src/renderer/components/bots/bot-view.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| worker_mark | workerMark | 163 | 50.23 | invert reviewer flag |
| worker_target | workTarget | 2,023 | 35.73 | invert reviewer test |
| worker_live | itemLive | 2,522 | 36.28 | replace waiting with queued |
| worker_done | itemWorkerDone | 1,440 | 39.57 | invert completion report |
| worker_listed | listedItemWork | 2,596 | 384.80 | invert review verdict |

Synthetic item details cover all six statuses, startup flags, linked
sessions, completion events and competing worker and reviewer states.
The list pilot uses default activity and an explicit review flag or no
verdict. It excludes historical evidence lookup and caller-supplied phase
overrides. No live sessions were opened.

One of two heavy slots was in use with 19 jobs waiting and 16 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 8,744 | 282 | 299,027 |

## Milestone 58

[Color fixtures](../native/blood/colors.ts) compare the helpers in
[theme-color.ts](../src/renderer/lib/theme-color.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| color_alpha | withAlpha | 5,439 | 42.01 | repeat red for green |
| color_luminance | luminance | 4,873 | 66.60 | decrease red weight |
| color_contrast | contrastRatio | 24,365 | 38.59 | use darker numerator |
| color_lab | toLab | 4,873 | 31.87 | increase a-axis scale |
| color_delta | deltaE | 24,365 | 41.06 | cross the chromatic terms |

Cases cover all 4,096 three-digit hex colors and all 256 grayscale bytes
for luminance, contrast, D65 Lab and CIE76, plus whitespace and invalid
inputs. Alpha uses the JavaScript spelling supplied by TypeScript. Text
and parse errors match exactly. Numeric outputs are compared as integers
after scaling by 10,000,000 and rounding. Contrast and distance use the
unrounded intermediate values.

Both heavy slots were in use with 18 jobs waiting and 16 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 63,915 | 287 | 362,942 |

## Milestone 59

[Sidebar fixtures](../native/blood/sidebar.ts) exercise the pure helpers in
[sidebar-memory.ts](../src/renderer/lib/sidebar-memory.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| fold_group | deviceGroupKey | 144 | 29.06 | replace LF with CR |
| fold_session | isRememberedSession | 346 | 36.77 | exclude exactly 200 units |
| fold_families | parseSidebarFamilies | 784 | 44.56 | drop one extra path on overflow |
| fold_flag | withFlag | 420 | 41.13 | skip unrelated keys |
| fold_menu | parseSidebarFolds (navHidden) | 413 | 42.21 | reverse bots-only exception |

Fixtures cover 200 UTF-16 units, ephemeral tab keys, duplicate paths,
50-entry eviction and canonical array indices. Family inputs are string
arrays. TypeScript supplies object entries in enumeration order and maps
non-boolean menu values to null. Only the navigation field is compared
for fold parsing. No preferences or local storage are accessed.

Both heavy slots were in use with 18 jobs waiting and 16 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,107 | 292 | 365,049 |

## Milestone 60

[Host fixtures](../native/blood/hostcolors.ts) compare
[device colors](../src/renderer/lib/device-color.ts) and
[sidebar memory](../src/renderer/lib/sidebar-memory.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| device_choice | isDeviceColorChoice | 47 | 33.21 | change opt-out spelling |
| device_auto | autoDeviceColor | 11,638 | 39.42 | change multiplier |
| device_header | deviceColorOf | 4,256 | 46.72 | reverse local default |
| device_saved | parseSidebarFolds (deviceColors) | 532 | 38.17 | invert choice validation |
| device_hosts | parseSidebarFolds (knownHosts) | 618 | 41.30 | stop one host early |

Synthetic IDs include all 11,172 precomposed Hangul syllables as suffixes,
supplementary code points and long strings. Saved colors retain the last
50 valid entries in JavaScript enumeration order. Hosts retain the first
50 distinct valid IDs, including those with empty names. The adapter maps
non-string choices to an invalid empty string and compares offline status
as a boolean on typed host records. No paired devices or storage are used.

One of two heavy slots was in use with 17 jobs waiting and 16 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 17,091 | 297 | 382,140 |

## Milestone 61

[Order fixtures](../native/blood/orders.ts) exercise
[project order](../src/renderer/lib/project-order.ts) and
[device order](../src/renderer/lib/device-order.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| order_drag | reorderProjects | 942 | 46.57 | clear unchanged lists |
| order_move | moveInOrder | 3,080 | 39.50 | reject first destination |
| order_local | withLocalProjectOrder | 15,400 | 40.56 | retain only local entries |
| order_devices | orderDevices | 7,744 | 44.46 | select missing devices |
| order_device_move | moveDevice | 3,080 | 48.90 | clear out-of-range moves |

Synthetic lists include repeated and missing IDs, empty keys, Unicode,
legacy paired paths separated by LF, and integer offsets from a set
spanning -100 to 100. Comparisons cover returned values and ordering.
They exclude array identity, fractional offsets and live device state.

One of two heavy slots was in use with 16 jobs waiting and 15 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 30,246 | 302 | 412,386 |

## Milestone 62

[Title fixtures](../native/blood/titles.ts) exercise the pure display helpers
in [session-title.ts](../src/renderer/lib/session-title.ts).

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit |
| --- | --- | ---: | ---: | --- |
| title_shown | shownSessionName | 384 | 38.16 | leave the colon |
| title_parts | sessionTitleParts | 4,992 | 44.33 | invert normalized equality |
| title_join | combinedTitle | 4,224 | 63.39 | replace middle dot |
| title_content | sessionHasContent | 784 | 43.14 | ignore a single counted message |
| title_label | sessionDisplayLabel | 1,960 | 42.34 | invert stored-name fallback |

Synthetic sessions cover case variants and repeated title prefixes,
Unicode whitespace, the legacy empty prompt, non-text prompts and
duplicate automatic names. TypeScript supplies the fallback for an
unnamed session, including task extraction and translation. Missing
automatic parts are compared as null. No session files are read.

One of two heavy slots was in use with 17 jobs waiting and 14 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 12,344 | 307 | 424,730 |

## Milestone 63

[Desktop fixtures](../native/blood/desktopnames.ts) compare the display
helpers in [agent-desktop-name.ts](../src/renderer/lib/agent-desktop-name.ts).
Each edited copy compiled and produced mismatches before the original passed.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| desktop_tool | isAgentDesktopTool | 648 | 29.82 | search anywhere | 216 |
| desktop_command | agentDesktopCommand | 648 | 42.30 | retain prefix separator | 108 |
| desktop_empty | isAgentDesktopNoMatch | 1,296 | 39.13 | treat find timeouts as empty instead of wait | 2 |
| desktop_lookup | isAgentDesktopLookupMiss | 1,296 | 38.27 | allow empty list and skills suffixes | 14 |
| desktop_summary | agentDesktopSummary | 1,536 | 54.62 | clip after 39 UTF-16 units | 768 |

Synthetic tool names and string arguments cover field precedence,
whitespace and clipping within a surrogate pair. The summary comparison
uses UTF-16 units. Lookup fixtures pass a nullable code to Blood and a
corresponding JSON envelope or transport failure to TypeScript. Envelope
parsing stays in TypeScript. No desktop calls are executed.

Both heavy slots were in use with 17 jobs waiting and 14 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 5,424 | 312 | 430,154 |

## Milestone 64

[Update notice fixtures](../native/blood/news.ts) compare synthetic version strings,
preferences and bilingual Markdown with [What's New](../src/renderer/lib/whats-new.ts).
Each single-line mutation runs in a disposable copy before the original is tested.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| news_final | endsWithFinalConsonant | 325 | 38.00 | replace terminal 6 with 7 | 10 |
| news_action | whatsNewAction | 182 | 38.34 | invert notes availability | 84 |
| news_body | pick via changelogSection | 1,500 | 69.43 | invert empty English fallback | 48 |
| news_section | changelogSection | 4,410 | 42.43 | invert heading match | 2,980 |
| news_releases | changelogReleases | 441 | 43.83 | disable per-release fallback | 100 |

Non-string preferences reach Blood as null. A single version heading exposes
the private language picker through changelogSection. Section and release
fixtures use LF and CRLF, repeated versions, nested headings, drafts and
missing translations. The pilots do not load the bundled changelog, persist
preferences, compare skipped versions or render the notice.

Both heavy slots were in use with 17 jobs waiting and 14 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 6,858 | 317 | 437,012 |

## Milestone 65

[Session picker fixtures](../native/blood/finder.ts) compare synthetic queries and rows with
[session search](../src/renderer/lib/session-search.ts). Each one-line edit is checked
and compared in a disposable copy before restoring the original for the passing run.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| finder_query | splitSessionQuery | 1,944 | 50.20 | change the path operator | 890 |
| finder_filter | matchesSessionOperators | 1,664 | 47.30 | invert term membership | 1,336 |
| finder_rank | rankSessions | 368 | 58.10 | put fuzzy hits before literal hits | 48 |
| finder_merge | mergeContentMatches | 1,024 | 66.84 | append only already ranked paths | 720 |
| finder_groups | partitionSessions | 1,024 | 54.08 | hide open rows instead of closed rows | 720 |

The parser covers quoted and unfinished operands, Unicode whitespace and adjacent
tokens. Case conversion is limited to ASCII. TypeScript supplies parsed timestamps
and collation ranks for alphabetical ties. Ranking reuses the UTF-16 fuzzy scorer.
Merge results include the decision to reuse the ranked list when nothing was added.
Partition cases use path membership for tabs and a predicate retaining open rows
even when their IDs are hidden. No session files or live tabs are read.

One of two heavy slots was in use with 15 jobs waiting and 13 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 6,024 | 322 | 443,036 |

## Milestone 66

[Avatar fixtures](../native/blood/avatars.ts) use synthetic IDs to check
[bot-face.ts](../src/renderer/lib/bot-face.ts) ([momobot MIT notice](../LICENSES/MIT-momobot.txt)).
Each single-line mutation runs in a disposable copy before the original passes.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| avatar_seed | hashSeed | 266 | 41.71 | change the multiplier | 265 |
| avatar_stream | seededStream | 1,330 | 59.48 | shift right by 16 | 1,064 |
| avatar_hue | legacyHueIndex | 4,362 | 107.84 | reduce legacy hue slots to eleven | 2,199 |
| avatar_traits | faceTraits | 1,862 | 37.74 | lower the cat eye offset | 266 |
| avatar_choice | chooseAppearance | 360 | 237.73 | discard later tied candidates | 296 |

The stream comparison recovers unsigned 32-bit words from the TypeScript samples.
Trait cases cover all six shapes and the default, with the same three-decimal
rounding as the renderer. [Appearance selection](../src/renderer/components/bots/bot-appearance.ts)
receives the shared palette and fixed samples in [0, 1), including one per slot
for both an empty roster and a roster using all 48 combinations. These checks
do not render SVG, animate faces or change stored profiles.

One of two heavy slots was in use with 14 jobs waiting and 13 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 8,180 | 327 | 451,216 |

## Milestone 67

[Palette fixtures](../native/blood/palettes.ts) compare the ten bundled palettes
and variations with the pure [theme builder](../src/renderer/lib/theme-builder.ts).
Each one-line mutation runs in a disposable copy before the original passes.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| palette_ansi | ansiRow | 2,600 | 214.11 | lower the text blend to 21% | 2,594 |
| palette_lines | buildTheme separators and selected surface | 520 | 43.68 | reuse normal opacity for strong lines | 456 |
| palette_washes | buildTheme diff, error and selection backgrounds | 640 | 39.81 | tint deletions with success | 160 |
| palette_shadows | buildTheme highlights and shadows | 512 | 46.03 | dim light highlights | 256 |
| palette_build | buildTheme | 90 | 50.00 | fall back to warning for queued status | 50 |

The complete comparison covers all 87 token names and values, label, description,
origin, scheme, ANSI and chart colors, focus ring and floating opacity. It includes
eight override combinations per preset, with zero opacity and missing roles.
TypeScript supplies the decimal spelling of optional line opacities and maps
missing origin to null. The pilots assume valid palette inputs. They do not
apply CSS or access stored preferences.

The only heavy slot was occupied with 12 jobs waiting and 13 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,362 | 332 | 455,578 |

## Milestone 68

[Role model fixtures](../native/blood/rolemodels.ts) compare synthetic catalogs
and saved selectors against [account helpers](../src/shared/accounts.ts) and
[role effort options](../src/renderer/lib/role-effort.ts). Each mutation changes
one line in a disposable copy, then the original is checked again.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| role_legacy | legacyModelAlias | 769 | 41.59 | accept the role selector instead of the bare alias | 196 |
| role_answers | modelAnswersTo | 216 | 38.89 | invert alias membership | 104 |
| role_lookup | findAccountModel | 1,620 | 50.80 | invert the sub-provider filter | 483 |
| role_effort | roleModelEffort | 1,008 | 49.46 | replace explicit effort with inferred effort | 39 |
| role_options | roleEffortOptions | 975 | 53.31 | swap native and stock effort ordering | 94 |

The last two pilots share account and model selection. Their fixtures use
synthetic provider and OMP accounts, missing references, Unicode ids, and
explicit efforts that disagree with the saved suffix. Comparisons cover the
catalog fields used for selection (id, name, provider, sub-provider, aliases
and efforts). Absent results map to null. No account storage or live model
requests are involved. The effort timings reflect the shared implementation.

One of two heavy slots was occupied with 12 jobs waiting and 12 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,588 | 337 | 460,166 |

## Milestone 69

[Route fixtures](../native/blood/routes.ts) use the shared provider alias table
and synthetic accounts to compare [provider grouping](../src/shared/account-provider.ts)
and [model keys](../src/shared/accounts.ts). Each mutation changes one line in
a disposable copy before the original passes.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| route_provider | accountProviderKey and accountListProvider | 310 | 50.14 | group the raw Antigravity id | 34 |
| route_tab | endpointOf and modelTabOf | 700 | 46.87 | retain the last slash of a slash-only address | 70 |
| route_model | accountModelKey and modelListKey | 1,200 | 43.13 | scope nova instead of auto | 300 |
| route_role | roleModelKey | 264 | 52.04 | use the saved id after catalog resolution | 42 |
| route_unique | uniqueRoleModels | 267 | 52.28 | discard unseen keys | 266 |

The fixtures cover public and custom destinations, missing providers, Unicode
ids, JSON escaping and legacy model names. Role keys reuse the catalog lookup
from milestone 68. The last comparison checks retained source positions so
that a duplicate with a different saved effort cannot replace the first row.
These pilots only compute keys and positions. They do not contact providers
or read account storage.

The only heavy slot was occupied with 13 jobs waiting and 11 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,741 | 342 | 462,907 |

## Milestone 70

[Pool fixtures](../native/blood/pools.ts) compare saved references and role
assignments with [orchestration helpers](../src/shared/orchestration.ts).
Each mutation changes one line in a disposable copy before the original passes.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| pool_ref | accountModelRefKey | 360 | 37.21 | include only empty provider paths | 240 |
| pool_read | roleModels | 63 | 65.84 | read alternates from a different role | 42 |
| pool_write | withRoleModels | 420 | 72.83 | repeat the primary in the alternate list | 350 |
| pool_fallback | pruneAccountFromOrchestration fallback chains | 288 | 70.03 | retain only empty role chains | 288 |
| pool_prune | pruneAccountFromOrchestration role and fallback changes | 768 | 80.72 | report only unchanged pools | 768 |

The reference key also serves the missing-account path in route_role. Pool
edits use indices into a table of synthetic references so speed, effort and
provider fields stay attached to the original objects. Tests cover all seven
roles, absent and null primaries, repeated models, empty and unknown chains,
and promotion of surviving alternates. The comparison covers the role fields,
fallback policy and ordered cleared roles. Unrelated rotation preferences and
persistence are outside these pilots.

One of two heavy slots was occupied with 12 jobs waiting and 12 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 1,899 | 347 | 464,806 |

## Milestone 71

[Registry fixtures](../native/blood/registry.ts) compare synthetic accounts
against the [account helpers](../src/shared/accounts.ts) and
[backend keys](../src/shared/account-channels.ts). Each mutation changes
one line in a disposable copy before the original passes.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| registry_backend | ipcBackendKey and ipcBackendsEqual | 121 | 41.24 | invert backend key equality | 100 |
| registry_models | withServableModels | 693 | 69.39 | reverse registration membership | 138 |
| registry_enabled | enabledAccounts | 113 | 63.14 | retain disabled accounts | 112 |
| registry_sources | groupAccountsByProvider for one account | 324 | 56.24 | use only fallback catalogs | 36 |
| registry_groups | groupAccountsByProvider across accounts | 600 | 63.18 | shift every account position by one | 588 |

The pilots reuse the provider alias and registration tables, catalog cleanup,
and company grouping. The custom tab pilot now shares the backend key helper.
The comparison checks filtered catalog rows, whether TypeScript returned a
different account object, and ordered companies, original account positions
and route sets. Fixtures distinguish absent registrations from an empty list
and vary profile hints, usage entries and live or fallback catalogs. They do
not access real accounts, credentials, provider services or stored settings.

Both heavy slots were occupied with 16 jobs waiting and 9.8 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 1,851 | 352 | 466,657 |

## Milestone 72

[Paste fixtures](../native/blood/pastes.ts) compare draft operations with
[Momo's paste helpers](../src/renderer/lib/paste-blobs.ts). The incremental
time measures a check after a single edit in a disposable copy. Each edited
binary must differ from the TypeScript reference before the original passes.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| paste_size | isMarkerSized and shouldOfferPasteMenu | 266 | 61.96 | collapse exactly 1,000 UTF-16 units | 21 |
| paste_marker | pasteMarkerText | 190 | 54.56 | drop the plus sign on line labels | 80 |
| paste_spans | pasteMarkerSpans | 540 | 56.34 | reverse known marker membership | 372 |
| paste_widen | widenToPasteMarkers | 2,731 | 41.13 | include a marker starting at the exclusive end | 86 |
| paste_expand | expandPasteMarkers and referencedPasteIds | 591 | 66.14 | resume copying at the marker start | 416 |

The size and label fixtures distinguish LF counts from UTF-16 lengths around
both thresholds. The scanner keeps byte ranges for literal substitution and
converts gaps to UTF-16 for editor positions. Six drafts exercise every
ordered pair of selection endpoints, including empty ranges. Synthetic
pastes include a released ID, repeated IDs, empty content, replacement
metacharacters and a nested marker. The fixtures drop their own IDs after
comparison. The pilots take snapshots of known IDs or contents. They do not
manage clipboard access, blob lifetime, undo history or submission.

One of two heavy slots was in use with 15 jobs waiting and 9.4 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 4,318 | 357 | 470,975 |

## Milestone 73

[Draft edit fixtures](../native/blood/pasteedits.ts) compare pure operations
on synthetic snapshots with [Momo's paste store](../src/renderer/lib/paste-blobs.ts).
Each disposable edit changes one line. The incremental check is timed before
comparing the edited binary and then the original with TypeScript.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| paste_edit | editPaste and getPaste | 360 | 201.61 | reverse known ID test | 360 |
| paste_inline | expandPasteMarkerAsText and getPaste | 360 | 45.66 | retain consumed content | 144 |
| paste_release | releasePaste, getPaste and dropPaste | 378 | 87.81 | evict on the sixteenth release | 211 |
| paste_consume | dropReferencedPastes across drafts | 256 | 45.59 | keep only consumed IDs | 256 |
| paste_fragment | danglingPasteFragment | 816 | 44.53 | stop after 23 trailing UTF-16 units | 20 |

Each edit and inline case owns its paste ID. The undo sequences exercise
reads, repeated releases, explicit drops and eviction around the 16-entry
limit. The consumption fixtures pair every subset of four IDs in one draft
with every subset in another. Fragment checks mask complete markers even
for unknown IDs and compare UTF-16 units because a 24-unit match can cut
through a surrogate pair. The pilots operate on snapshots and action lists
without clipboard access or interaction with a running composer.

One of two heavy slots was in use with 15 jobs waiting and 9.0 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 2,170 | 362 | 473,145 |

## Milestone 74

[Restart fixtures](../native/blood/restarts.ts) compare synthetic transcript
evidence with [Momo's restart helpers](../src/shared/restart-cuts.ts). Each
incremental check measures one disposable edit before comparing the changed
binary and the original with TypeScript.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| cut_empty | endedWithoutMessage | 2,803 | 39.06 | change the no-output placeholder | 153 |
| cut_named | restartEvidence for restart notes | 584 | 76.46 | substitute intent for current activity | 219 |
| cut_jobs | restartEvidence for decoded job results | 1,181 | 46.57 | classify completed tasks as failed | 215 |
| cut_index | restartCuts | 977 | 91.65 | mark nonempty outcomes instead | 836 |
| cut_mark | markCut, restartCutNote and unmarkCut | 1,920 | 55.65 | require a different run | 192 |

The pilots take typed note rows and jobs with their individual result texts.
TypeScript builds single-job notices and multi-job sections for the reference.
The Blood comparison covers the classification after section extraction,
the latest note per agent, consumption by a delivery, and the distinction
between historical deliveries and current agent marks. Message positions
stand in for object identity. Run checks include missing numbers, zero,
later runs, repeated marking and restoring the original status. These tests
do not restart an app, resume an agent or exercise the transcript cache.

One of two heavy slots was in use with 11 jobs waiting and 7.0 GiB free.

| Track | Added modules | New comparisons | Cumulative modules | Cumulative comparisons |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 7,465 | 367 | 480,610 |

## Milestone 75

[Notice fixtures](../native/blood/notices.ts) compare synthetic completion
messages with [async result parsing](../src/shared/async-results.ts) and
[completion events](../src/renderer/components/chat/completion-events.ts).
Each timed incremental check changes one line in a disposable copy before
the changed and original binaries are compared with TypeScript.

| Blood pilot | TS reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| notice_text | completionNoticeText | 567 | 38.85 | keep the closing angle bracket | 442 |
| notice_results | asyncJobResults | 1,125 | 63.04 | require two IDs for unsectioned text | 39 |
| notice_evidence | restartEvidence | 2,475 | 207.93 | look up output by agent ID | 801 |
| notice_failures | isCompletionMessage, launchCompletionDaemons and completionFailureCount | 1,200 | 237.37 | count only task failures in deliveries | 200 |
| notice_ledger | backgroundJobVerdicts and deliveredJobCalls | 1,354 | 44.97 | clear the lost flag on interrupted calls | 416 |

The 6,721 cases include Unicode line breaks, repeated job IDs, unsectioned
output, silent task failures and late reports after restart. The ledger
uses message positions as unique call IDs and one snapshot per wait.
Fixtures use typed events and string content. They do not exercise live
processes, message hydration or cache invalidation.

Rust was deferred with 12 checks waiting and 5.3 GiB free at startup.

| Language | New modules | New cases | Total modules | Total cases |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 5 | 6,721 | 372 | 487,331 |

## Milestone 76

### Release and visual checks ranked by reuse

The first local tool replays artifacts without launching the app. It does not
change the release gate. [package.json](../package.json) points to scripts
and Playwright. The specs are in `e2e/`, with no root `tests/` directory.
[release.yml](../.github/workflows/release.yml) runs packaged Tauri smoke
and update gates. [windows-app-set.yml](../.github/workflows/windows-app-set.yml)
shards Windows `@smoke`. The full Playwright run is separate.

| Order | Code and reusable input | Blood scope | Keep with the current host |
| --- | --- | --- | --- |
| 1a local | [First launch](../e2e/first-launch-window.e2e.ts#L77), [Preview](../e2e/preview.e2e.ts#L224), [before paint](../e2e/window-before-paint.e2e.ts#L89) | Replay color counts, luma and Preview paint. Later consider before-paint point samples. | [Sharp conversion](../e2e/screenshot-bitmap.ts), timing, PowerShell compositor capture, WebView and native Preview surfaces |
| 1b local | [Usage geometry JSON](../e2e/sidebar-usage-layout.e2e.ts#L49), [narrow layout](../e2e/narrow-layout.e2e.ts#L15) | Replay popover bounds, font, visibility and clipping. Later add horizontal overflow and detail width. | DOM, font loading, CSS, accessibility queries and interactions |
| 1c local | [Package scan](../scripts/verify-no-node.ts#L186), release.yml lines 721 and 1419 | Batch Node basename decisions on a staged tree | Filesystem traversal, required executables, bundled browser and Electron checks, process tracing |
| 2a cross-platform | [check:contracts](../scripts/check-contracts.ts), [captured rows](../scripts/check-captured-tables.ts#L39), [phone budget](../scripts/check-main-bundle.ts#L763) | Compare ordered rows and static chunk totals, reject desktop imports | [Peer tests](../scripts/tooling/peer-contract.test.ts), Git reads, parsing, graph extraction and [input freshness](../scripts/build-cache.ts#L117). A skipped stale bundle still needs the release build. |
| 2b profile first | [licenses:check](../scripts/generate-third-party-notices.ts#L1086), [build:native](../scripts/build-native.ts#L143) | Compare normalized lists or manifest fields only if repeated scans justify the cost | Dependency resolution, license texts and policy, hashing, compiler inputs, Cargo, staging and signing |
| Retain | [Playwright config](../playwright.config.ts#L38), [shell launcher](../e2e/fixture/shell-launch.ts), [web performance](../e2e/web-perf.e2e.ts#L384), [native smoke](../scripts/tauri-native-smoke.ts) | Consume recorded measurements only | Chromium and WebKit rendering, real OS windows, upgrade tests, fixture lifecycle, retries and traces |

The installed ego-browser 2.3.1 exposes `goto`, `evaluate`, `screenshot` and
CDP. The mentions in `scripts/sync-pstack.ts` only supply agent guidance. For a local pass, start the loopback [Vite fixture](../vite.harness.config.ts),
reuse a task tab, set the viewport and device scale, open the blocked usage
fixture and collect the same DOM fields as the spec. Blood can decide whether
the captured result fails. Browser control still needs the JS driver.
Playwright locators, assertions, isolated profiles and the Tauri launch alias
are not drop-in APIs in ego-browser. Keep stock Preview browser selection.

Replaying avoids another launch and capture. The Windows spec records a cold
PowerShell capture taking over 10 seconds. That is not a CI saving for a
required fresh run. Before CI adoption, replay identical known-good and
known-bad artifacts on macOS 14 and Windows x64, pin fonts, DPI, viewport
and browser revisions, require matching decisions, measure end-to-end time
including startup and transfer, and retain the original gate on errors.
Keep Blood 0.0.28 local until platform and MIT notice checks pass.

### Local replay

Run from the repo root with the pinned compiler installed and a private
`MOMO_SCRATCH_DIR`. Build once per source change. Pass only a trusted local
binary. A failing input or a tool error gives a nonzero exit code.

```sh
D="${MOMO_SCRATCH_DIR:?}"
(cd native/blood/pilots && ../.local/0.0.28/blood build pilots.preflight_frame.main -o "$D/frame")
bun native/blood/preflight.ts screen "$D/frame" src/renderer/public/screenshots/wide.png
```

Use `screen` for the first-launch inset, `renderer` for renderer color
diversity or `preview` for the native child paint predicate. A dark flat
image can pass Preview alone. PNGs up to 16,777,216 pixels use premultiplied
BGRA on stdin. The three decisions are independent. The sampled deviation
is reported in thousandths, with the unrounded value used for the decision.

The TS fixtures mirror the inline Playwright predicates because importing
a spec registers tests. Review both when thresholds change. For two local
ego-browser captures (1280×560 and 1280×860, DPR 1), statistics agreed.
After one warmup, ten runs per frame gave median TS times of 1.00 and
1.47 ms, versus 4.15 and 4.53 ms with Blood startup and pipe transfer.
Both started with decoded BGRA. Keep the in-process TS hot path.

| Blood pilot | Reference | Matches | Single-line check (ms) | Disposable edit | Mismatches |
| --- | --- | ---: | ---: | --- | ---: |
| preflight_frame | pixelStats and Preview paint | 982 | 44.52 | accept eight colors | 4 |
| preflight_usage | sidebar-usage-layout geometry assertions | 486 | 36.06 | reject contact with the status bar | 162 |
| preflight_node | isNodeFile | 1,889 | 39.74 | allow exe instead of so as a library extension | 67 |

Replay the existing `geometry-<height>` attachment as a JSON file. The
five flags correspond to the spec's screen top, bar edge, visible provider
count, minimum font size and clipped labels. The separate scroll-height
and interaction checks require the live fixture. In a local ego-browser
run at both heights, all five flags passed. An edited copy with 11 px text
and one clipped label failed both relevant checks.

```sh
(cd native/blood/pilots && ../.local/0.0.28/blood build pilots.preflight_usage.main -o "$D/usage")
bun native/blood/preflight.ts usage "$D/usage" "$D/geometry-560.json"
```

For a staged package, `node` reads at most 512 basenames per batch,
does not descend into symlink entries and fails on an empty tree. A clean
name scan still requires the full `verify-no-node.ts artifact` check.

```sh
(cd native/blood/pilots && ../.local/0.0.28/blood build pilots.preflight_node.main -o "$D/names")
bun native/blood/preflight.ts node "$D/names" "$STAGED_APP"
```

[Verification](../native/blood/preflights.ts) also runs the CLI against
the checked-in wide and narrow PNGs, accepted and clipped geometry, and a
synthetic app tree before and after adding a forbidden library. These
integration checks are separate from the 3,357 fixture comparisons.
No Rust checks were scheduled during the concurrent release.

| Language | New modules | New cases | Total modules | Total cases |
| --- | ---: | ---: | ---: | ---: |
| Rust | 0 | 0 | 1 | 144 |
| Blood | 3 | 3,357 | 375 | 490,688 |
