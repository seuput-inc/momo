/**
 * Check runs, pure half (./check-runs.ts wires it): one static per-turn section telling the agent to run heavy
 * commands in the computer's heavy slots (`momo run --heavy`) and test suites through `momo check`, which reuses
 * only results whose inputs are unchanged, reruns failures alone, keeps flaky tests visible and survives an Momo
 * restart (`native/momo/crates/checks`). Measured before it: one project's release check took 142 minutes and was
 * run from scratch three times, the last after a 7-line change; checks took 22-77 % of tool time in this
 * computer's sessions.
 *
 * Every session gets it, subagents included: the `momo` CLI is on the PATH of everything Momo spawns, and its
 * local commands need no running Momo and no control socket.
 *
 * No omp imports (not even types): the GUI's vitest loads this file directly.
 */

export const CHECK_RUNS_SECTION_ID = "check-runs";

export const CHECK_RUNS_SECTION = `<check-runs>
Run a test suite or a project's check script as \`momo check -- <command>\`: it reuses results whose inputs are unchanged, reruns only what failed, keeps flaky tests visible, takes a heavy slot itself and keeps running across an Momo restart (\`momo check attach\` follows it again).
For a check's result, never poll it or read its log: \`momo checks wait [id]\` (bash \`async: true\` when it may take long) ends when the run ends and prints the judgment as JSON (verdict green, red or unknown; each failed test with its first error and whether it is known flaky; what to do next), exit code 0 green, 1 red, 4 unknown. Report a check green only from a green answer. \`momo checks status\` lists this computer's heavy slots and check runs with the session that started each.
Wrap any other heavy command (a build, a type check, a dev server for e2e) as \`momo run --heavy -- <command>\`, so this computer runs only as many at once as it can hold.
</check-runs>`;
