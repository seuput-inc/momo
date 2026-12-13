/**
 * Background checks, pure half (./background-checks.ts wires it): one short per-turn prompt section telling the
 * agent how its tests, builds, lints and typechecks reach the background and to keep working on what does not depend
 * on them. A model that does not know how long a suite takes runs it in the foreground and waits (measured: AGENTS.md,
 * Background checks).
 *
 * Two texts, by what the running omp's bash tool takes:
 * - omp 19.4.10 and later (the tested omp): no `async` parameter and no `async.enabled` setting. A command still
 *   running after the shared 60 s foreground window moves to the background by itself (`details.async`), and its
 *   result arrives by itself. The section says to run checks as plain commands, never `cmd &`: a check sent off with
 *   `&` ends its call at once with exit 0 and leaves only `details.backgroundJobs`, which the work card cannot judge,
 *   and stock delivers no quick success of such a job.
 * - an older omp: bash `async: true`, while stock `async.enabled` is on (the bash tool has no `async` parameter
 *   otherwise, and the section is left out).
 *
 * The section reaches every session Momo runs, subagents included (they run checks too). It is left out while an
 * Autopilot run owns the session (parent or child): its cycle report is checked against the turn's own tool calls
 * (autopilot-verify.ts), and a background job's call carries no verdict.
 *
 * The text is static per omp, so the provider's prompt cache holds across turns.
 *
 * No omp imports (not even types): the GUI's vitest loads this file directly.
 */

export const BACKGROUND_CHECKS_SECTION_ID = "background-checks";

/** A run that predates the last edit says nothing about it: the same line in both texts. */
const STALE_RUN =
	"A run that started before your last edit to the code it covers says nothing about that code: never wait for it, cancel it if it is still going, and run the check once on the edited tree.";

/** The tested omp's text (omp 19.4.10+: no bash `async`, a command past 60 s moves to the background by itself). */
export const BACKGROUND_CHECKS_SECTION = `<background-checks>
Run tests, builds, lints and typechecks as plain bash commands, never \`cmd &\`: one still running after 60 s moves to the background by itself and its result arrives by itself, so keep working on steps that do not depend on it and call \`wait\` when nothing else is left. Read the result before you say the work is done and before an edit that depends on it.
${STALE_RUN}
</background-checks>`;

/** An older omp's text (bash `async: true`, while stock `async.enabled` is on). */
export const ASYNC_BACKGROUND_CHECKS_SECTION = `<background-checks>
Run tests, builds, lints and typechecks with bash \`async: true\` by default (how long a suite takes is rarely known up front), then keep working on steps that do not depend on the result. It arrives by itself; call \`wait\` when nothing else is left. Read it before you say the work is done and before an edit that depends on it.
${STALE_RUN}
Keep a run in the foreground only when the very next step needs its output, when it must be watched interactively, or when it would fight another run for the same lock, port or build directory.
</background-checks>`;

export interface BackgroundChecksGate {
	/**
	 * Stock `async.enabled` (an omp before 19.4.10: the bash tool takes `async` while it is on); `undefined` when the
	 * running omp has no such setting (19.4.10+, the bash tool never takes `async`).
	 */
	asyncEnabled: boolean | undefined;
	/** The branch journals a running or stopping Autopilot run. */
	autopilot: boolean;
}

/** The section text for this session, or undefined for none. */
export function backgroundChecksSection(gate: BackgroundChecksGate): string | undefined {
	if (gate.autopilot) return undefined;
	if (gate.asyncEnabled === undefined) return BACKGROUND_CHECKS_SECTION;
	return gate.asyncEnabled ? ASYNC_BACKGROUND_CHECKS_SECTION : undefined;
}
