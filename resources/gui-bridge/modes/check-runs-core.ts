/** Prompt for reusable suite results and their final verdict. */

export const CHECK_RUNS_SECTION_ID = "check-runs";

export const CHECK_RUNS_SECTION = `<check-runs>
For reusable suite results, use \`momo check -- <command>\`: it reuses results whose inputs are unchanged, reruns only what failed, keeps flaky tests visible, and keeps running across a Momo restart (\`momo check attach\` follows it again).
For a check's result, never poll it or read its log: \`momo checks wait [id]\` (a plain command: past 60 s it moves to the background and its answer arrives by itself) ends when the run ends and prints the judgment as JSON (verdict green, red or unknown; each failed test with its first error and whether it is known flaky; what to do next), exit code 0 green, 1 red, 4 unknown. Report a check green only from a green answer. \`momo checks status\` lists check runs with the session that started each.
</check-runs>`;
