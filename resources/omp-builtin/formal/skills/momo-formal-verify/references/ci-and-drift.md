# CI guards and drift detection (W5, W6)

> Adapted from opum-ai/proof-skills (MIT, Opum AI). See LICENSES/proof-skills-MIT.txt in the Momo app resources.

A model that runs only once rots. Two mechanisms keep it alive:
- **CI** re-checks the model on every change.
- **Drift detection** re-checks that the model still describes the code.

One script does both: `bun <skill-dir>/scripts/verify-all.ts formal --strict-drift`. `<skill-dir>` is the folder of SKILL.md. It reads `formal/manifest.json` ([persist.md](persist.md)) and, for every model, re-runs the TLC matrix or configs (`tlc.ts`), the Lean build and trust audit (`lean-check.ts`), the mutations (`mutate.ts`), resolves every `@code` tag in the model's folder, and compares the covered files with the model's `syncCommit`. It prints one `ok`, `DRIFT`, `FAIL`, `skip` or `NOT CHECKED` line per check and a `PASS` or `FAIL` line per model. Exit 0 means all of it passed; 1 means a check failed; 3 means a tool was UNAVAILABLE (not checked); 2 means a bad manifest or arguments. `--only <id>` selects one model, `--skip-mutations` leaves the mutation run out (for a quick PR tier; run the mutations nightly).

## Getting the scripts into CI

The scripts are self-contained TypeScript that need only Bun. They fetch the pinned TLC (tla2tools release 1.8.0 and CommunityModules, SHA-256 checked) and a Java runtime only if no working Java exists, or the pinned Lean toolchain, into a cache on first use. A repo that wants CI has two options:

1. **Vendor them (recommended).** Copy the skill's `scripts/` folder and the assets the scripts read (`assets/toolchain.json`, `assets/findings.schema.json` for `report.ts`, `assets/lean-template` for `new-lean.ts`) into the repo, for example:
   ```
   formal/tools/scripts/        (copy of <skill-dir>/scripts, without scripts/statechart unless you use it)
   formal/tools/assets/toolchain.json
   formal/tools/assets/findings.schema.json
   formal/tools/assets/lean-template/   (copy of <skill-dir>/assets/lean-template; only for new-lean.ts)
   ```
   The scripts find the assets at `../assets/` relative to `scripts/`, so keep that layout. `bun formal/tools/scripts/verify-all.ts formal ...` then runs on any machine with Bun. Re-copy when Momo's skill changes the pins, and review the diff (the pin file holds the download URLs and SHA-256 sums).
2. **Check the skill out.** Keep a pinned copy of the skill in another repo or a release asset and fetch it in the job. The commands are the same with another path.

Without Bun, TLC can be called directly: the raw commands are in [tlc-cli.md](tlc-cli.md). That route gives up the matrix, the mutations and the drift check.

Set `MOMO_FORMAL_CACHE` to a folder inside the workspace and cache it between runs. Set `MOMO_FORMAL_OFFLINE=1` in a sandbox that must not download: the scripts then report UNAVAILABLE (exit 3) and the job fails instead of passing unchecked.

## Config tiers

| Tier | When | Budget | Contents |
|---|---|---|---|
| fast | every PR touching covered files | under 2 min per model | smallest bounds that still catch every past bug; all safety invariants; bug-mode configs that must fail (`"expect": "violation"` in `matrix.json`); the mutation set |
| deep | nightly | under 60 min | larger bounds (`constants` overrides in a second matrix), liveness configs, simulation with `-- -simulate num=100000 -depth 100` in `args` |
| proof | every PR touching `lean/` | `lake build` time | all theorems, zero `sorry`, axiom audit (`lean-check.ts`) |

A tier is a model entry in the manifest. A model has one `matrix`, so the deep tier is a second entry with its own matrix file, pointing at the same spec and `covers`, with `"tier": "deep"` (an id ending in `-deep` counts as deep when it says nothing). `verify-all.ts` selects by tier:

```
bun verify-all.ts formal                 # --tier fast, the default: the inner loop and every PR
bun verify-all.ts formal --tier deep     # every model, fast and deep: scheduled (nightly) runs
bun verify-all.ts formal --only <id>     # one model, whatever its tier
```

The first line of the output lists the models it ran and the ones it left for `--tier deep`, so a CI log shows what the PR job did not cover. `--stamp` stamps only the models that ran. A `matrix` run that needs more than ten minutes sets `timeoutSec` (the default stops a run at 600 s as "timed out (no verdict)"; `tlc.ts` prints TLC's progress meanwhile). A matrix run marked `"tier": "deep"` is skipped by `--tier fast` inside a fast model, so a model keeps its quick runs in the inner loop and runs the long one in the scheduled job.

```json
{ "id": "job-lease", "kind": "tla", "dir": "job-lease/tla", "spec": "JobLease.tla", "matrix": "matrix.json", "mutations": "mutations.json", "covers": ["src/worker.ts"], "syncCommit": "<sha>" },
{ "id": "job-lease-deep", "tier": "deep", "kind": "tla", "dir": "job-lease/tla", "spec": "JobLease.tla", "matrix": "matrix-deep.json", "covers": ["src/worker.ts"], "syncCommit": "<sha>" }
```

See [matrix.example.json](../assets/templates/matrix.example.json) for a fast matrix with a bug-mode run, and [mutations.md](mutations.md) for the mutation set.

## GitHub Actions: TLA+ (fast tier, every PR)

```yaml
name: formal
on:
  pull_request:
    paths: ["formal/**", "src/**"]        # narrow "src/**" to the manifest's covers
jobs:
  tla:
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        model: [job-lease]                # one entry per fast TLA+ model id in formal/manifest.json
    env:
      MOMO_FORMAL_CACHE: ${{ github.workspace }}/.formal-cache
    steps:
      - uses: actions/checkout@v4
        with: { fetch-depth: 0 }          # drift runs git diff from syncCommit; a shallow clone cannot see it
      - uses: oven-sh/setup-bun@v2
      - uses: actions/setup-java@v4
        with: { distribution: temurin, java-version: "21" }
      - uses: actions/cache@v4
        with:
          path: .formal-cache
          key: formal-tla-${{ hashFiles('formal/tools/assets/toolchain.json') }}
      - name: Model check, mutations, drift
        run: bun formal/tools/scripts/verify-all.ts formal --only ${{ matrix.model }} --strict-drift
```

(`--tier fast` is the default, so `bun formal/tools/scripts/verify-all.ts formal --strict-drift` without `--only` runs every fast model in one job.) The pin file fixes the TLC version, so a nightly upstream release cannot turn CI red with no code change. Bump the pin on purpose, in its own PR.

## GitHub Actions: Lean (proof tier)

```yaml
name: formal-lean
on:
  pull_request:
    paths: ["formal/**/lean/**", "src/**"]
jobs:
  lean:
    runs-on: ubuntu-latest
    strategy:
      fail-fast: false
      matrix:
        model: [queue]                    # one entry per Lean model id in formal/manifest.json
    env:
      MOMO_FORMAL_CACHE: ${{ github.workspace }}/.formal-cache
    steps:
      - uses: actions/checkout@v4
        with: { fetch-depth: 0 }
      - uses: oven-sh/setup-bun@v2
      - uses: actions/cache@v4
        with:
          path: .formal-cache
          key: formal-lean-${{ hashFiles('formal/tools/assets/toolchain.json') }}
      - name: Build, trust audit, mutations, drift
        run: bun formal/tools/scripts/verify-all.ts formal --only ${{ matrix.model }} --strict-drift
```

The Lean toolchain is a 0.9 GB download and about 3 GB on disk (about 4 GB at the peak while it unpacks), so cache it. The job fails on `sorry`, `admit`, user axioms, `#exit`, `debug.skipKernelTC`, `native_decide`, or any theorem whose axioms go beyond `propext`, `Classical.choice` and `Quot.sound` (the audit of `lean-check.ts`). The audit also re-checks the build with the toolchain's `leanchecker` (the kernel), covers every module of the project's libs (not only what the root imports), and fails when it audited zero declarations; `--allow-native` makes `implemented_by` and `extern` blocking.

## Spreading a run over CI jobs (`shard.ts`)

A TLC check never depends on another's result: every matrix run is one check, and a mutation run is the unmutated model under the checker's config, the unmutated model under each config a mutation brings, and each mutation. On one runner they run one after another or a few at a time, so a run takes about their sum (hours for a model with a large state space and twenty mutations). `shard.ts` lets a CI job per check run them side by side and `verify-all.ts --verdicts` print the report from what they recorded:

```
bun shard.ts plan formal --tier fast [--only id] [--skip-mutations] --github-output   # step 1: the `matrix` of jobs ($GITHUB_OUTPUT)
bun shard.ts run  formal --tier fast [--only id] --units "<model>/<unit> ..." --out verdicts [--cache .cache]   # one matrix job
bun verify-all.ts formal --tier fast [--only id] --verdicts verdicts [--stamp]       # the last job: the one report, drift, stamp
```

The flags of `plan`, `run` and `verify-all` must be the same: they decide which checks exist (a unit id holds its run's position in the tier's matrix). `plan` packs the checks into the matrix's jobs: a check expected to take 100 s or more gets a runner of its own (heaviest first) and the short ones share jobs of about four minutes, because a runner is a scarce thing (an account runs about twenty at once, and a job's checkout and Bun set-up cost tens of seconds). The expected time is what `formal/shard-costs.json` records (`bun shard.ts costs <verdicts folder> --into formal/shard-costs.json`, from the `formal-verdict-*` artifacts of a run: `gh run download <id> -p 'formal-verdict-*' -D verdicts`, then merge the folders), else a guess by kind; a wrong guess changes the time, never a verdict. More jobs than a matrix holds (256) are dealt over 256; `run` writes `verdicts/<model>/<unit>.json` for each unit it is given, and a check that fails is a verdict, so its job still succeeds (a job that fails is a missing verdict, which the report prints as a failure, never a pass). `verify-all --verdicts` runs no TLC: the matrix lines, the mutation report, its exit code, the `@code` tags, the drift check and `--stamp` are the code of a serial run, fed with the recorded verdicts. The repo's `formal.yml` is this layout (plan, run, collect, publish). Lean models are not spread: run them with `verify-all.ts --only <id>`.

Worker counts: a matrix run that must pass and checks only safety properties (invariants, `[][...]_vars` action properties) runs with every core, because a pass is the same whatever the thread count; a run that must fail, or has a liveness property (`<>`, `~>`, fairness), keeps one worker so its counterexample is the same shortest one each time. A mutation check uses the mutations file's `checker.workers` when the property it keeps is a safety property, else one. A `workers` of the matrix run or of the checker always wins.

**Reusing a verdict.** `run --cache <folder>` keeps each settled verdict under the digest of the check's input and serves it instead of running TLC (the report says `cached` and prints the original run's time). The digest covers the normalized text of every `.tla` module in the spec's folder (comments blanked, trailing blanks and blank lines dropped, so an `@code` tag may be added, moved or reworded; a code change, a changed indentation of a conjunction list and a comment's length in front of code on the same line are changes), the config TLC reads (after a constants override or a property isolation), the worker count, `-deadlock` and extra arguments, the pinned jar digests and the exact `java -version` text; never the time limit. This is sound under the stamp rules because a stamp must reflect the covered code and the model's inputs, and TLC's verdict is a function of the digest's input alone: what ties the model to the code (the `@code` tags resolved against this commit, the drift check, and before a stamp is published the comparison of the model's files and the covered code with the verified commit) is never cached and runs on every run. A cache never serves a verdict under another digest, so it never serves one for different spec text. Only a verdict that settles the matter is cached: a matrix run that ended as the matrix expected (so a failure is always rerun, and its trace always names the lines of the text it ran), a mutation check that passed or failed. A timeout, a TLC error, an unsound run and an unavailable tool are run again. In CI the cache is `actions/cache` keyed by the job's digest; a cache belongs to the branch that made it and to the default branch, so run the workflow on the default branch (no stamp) after a model change lands to give every branch the verdicts.

## GitHub Actions: deep tier (nightly)

```yaml
name: formal-deep
on:
  schedule: [{ cron: "17 3 * * *" }]
  workflow_dispatch: {}
jobs:
  deep:
    runs-on: ubuntu-latest
    timeout-minutes: 90
    env:
      MOMO_FORMAL_CACHE: ${{ github.workspace }}/.formal-cache
    steps:
      - uses: actions/checkout@v4
        with: { fetch-depth: 0 }
      - uses: oven-sh/setup-bun@v2
      - uses: actions/setup-java@v4
        with: { distribution: temurin, java-version: "21" }
      - uses: actions/cache@v4
        with:
          path: .formal-cache
          key: formal-all-${{ hashFiles('formal/tools/assets/toolchain.json') }}
      - run: bun formal/tools/scripts/verify-all.ts formal --tier deep --strict-drift
```

## Drift detection

Drift has two layers.

**Mechanical (`verify-all.ts`, runs on every PR).**
- Every `@code path:lines` tag of every model is resolved. The run fails if the file is missing or the line range runs past the end of the file. This catches moved and deleted code.
- The covered code is compared with the model's `syncCommit`, committed or not: whole files by `git diff --name-only`, a covered function (`file#name`) by its text then and now, a line range (`file:a-b`) by the diff hunks that touch it (`persist.md`). Without `--strict-drift` the run prints each changed entry and a `DRIFT  <id>: drift - DRIFT: ...` line (never `ok`) but still passes: it is a prompt to look. With `--strict-drift` it fails: the PR author must update the model, confirm it describes the new code, and move the stamp (`verify-all.ts formal --only <id> --stamp`), or explicitly waive it ([persist.md](persist.md#the-sync-commit)). A model with covered files and no `syncCommit` yet fails under `--strict-drift` and is skipped otherwise.
- A `syncCommit` that is not a commit of the checked-out repository fails the drift check, and on a shallow clone it says "shallow clone: fetch with depth 0" (`fetch-depth: 0`). After a squash or rebase merge removed the stamped commit, re-stamp on the main branch: `verify-all.ts --stamp` stamps over such a `syncCommit` and prints a NOTE (stamping says you checked the model against the covered code as it is now).

**Semantic (needs more than a diff).** The code at the same lines can start doing something else while every tag still resolves. Use one of:
- **Review.** The drift loop in [persist.md](persist.md#b-maintain-the-verification-the-drift-loop): read every change to covered code against the model.
- **Trace validation.** Implementation logs replayed through the spec ([trace-validation.md](trace-validation.md)). The strongest option, and it runs continuously.
- **Model-based testing.** Traces generated from the spec drive the real code: TLC's `-- -simulate` output or a small driver that walks the matrix's traces, one test per trace.
- **Differential testing.** A Lean executable model compared with the real function on random or enumerated inputs ([lean-patterns.md](lean-patterns.md), section "Differential testing").

## PR nudge

A CODEOWNERS entry for the covered paths, or a PR template checkbox:

```
- [ ] This PR touches files listed in formal/manifest.json `covers` or in formal/*/CORRESPONDENCE.md → model updated and re-stamped / not needed because …
```

## Proving the CI job has teeth

After adding a job, push a deliberately broken scratch change (for example remove the guard that a mutation targets in the model, or alter a covered file without touching the model) on a throwaway branch and confirm the job turns red for the right reason. Then drop the branch. A guard that was never seen failing is a draft.
