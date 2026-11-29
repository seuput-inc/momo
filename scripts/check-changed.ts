/**
 * The agent's quick edit loop (AGENTS.md › Build and the agent loop): a smoke pass over the checks most likely to fail
 * because of what changed, in seconds. Its vitest and Playwright picks follow names and imports, so a pass is never a
 * verdict: the verdict is the branch's runner run (`bun scripts/ci-run.ts ci --ref <branch> -f batch=true`, e2e
 * `bun scripts/ci-run.ts e2e-nightly --ref <branch> -f specs=…`), and every pass line names it. It holds no lock as a whole (`scripts/build-lock.ts`):
 * the checks take a `vitest` slot, the build the `build` slot, Playwright a `playwright` slot.
 *
 *   bun run check:changed [--base <ref>] [--no-e2e] [--list]
 *
 * "Changed" is the working tree against HEAD (or `--base`) plus untracked files, under `src/`, `e2e/`,
 * `resources/`, `scripts/` and the root configuration (`scripts/changed-scope.ts`): a root build input also builds,
 * and a test-runner input (vitest's config, package.json, bun.lock) runs the whole vitest suite.
 *
 * 1. Side by side: typecheck (always whole: a type error shows up far from the
 *    edit), biome on the changed files, the surface policy, vitest, and
 *    `scripts/lint-fix-tests.mjs` over this branch's unpublished commits. vitest runs
 *    `vitest related` (every test file that imports a changed file, directly or
 *    transitively) while the change reaches at most `RELATED_CAP` test files; a wider
 *    change runs the tests one step away (changed tests and tests importing a changed
 *    file) and says how many it leaves to CI's `check` (`scripts/changed-tests.ts`, with
 *    the measurement behind it). Either way it also runs every test whose text names a
 *    changed file, a deleted one or CHANGELOG.md included (`scripts/changed-readers.ts`).
 * 2. Then, unless `--no-e2e` (which leaves both to the branch's CI run) or nothing matches: `bun run build` (reused when
 *    out/ matches) and the Playwright specs that touch what changed: a changed
 *    spec, a spec whose file name or text mentions a changed source file's
 *    name (`layout/work-board/WorkBoard.tsx` finds `e2e/work-board.e2e.ts`), or a
 *    spec that uses the English text a changed component shows ("Search themes…";
 *    `scripts/changed-specs.ts`), and for a stylesheet the components using the classes of
 *    the rules it touched. That is a name match, not a dependency graph; the release gate (`bun run gate`)
 *    still runs every spec. A browser of Playwright's own (`chromium`,
 *    `webkit`) a picked spec imports but that is not installed gets one
 *    warning line, before the specs and again after a failed run.
 * 3. A change to e2e shared support (harness, fixtures) matches no single spec:
 *    the run says that no e2e ran and names the full check, `momo check -- bunx playwright test`.
 * 4. A change that picks the parity sheet's spec (`e2e/parity.e2e.ts`, which registers nothing on its own) runs
 *    every parity surface forward and in reverse order instead (`bun run parity -- --both-orders`, about 5.5 min).
 *
 * `--list` prints the chosen specs and exits without taking the lock.
 */
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { en } from "../src/renderer/locales/en";
import { acquireLock, describeExit, type RunResult, run, runLocked, runSteps } from "./build-lock";
import { changeBase, changedPaths, changedReaders } from "./changed-readers";
import { biomeFiles, changedScope } from "./changed-scope";
import { specsFor } from "./changed-specs";
import { pickTests, RELATED_CAP, reach, sourceImports } from "./changed-tests";
import { CAPTURED_TABLE_INPUT } from "./check-captured-tables";
import { browsersNeeded, missingBrowsers, missingBrowsersNotice } from "./e2e-browsers";

const args = process.argv.slice(2);
const flag = (name: string) => args.includes(name);
// `--base origin/main` on a branch behind main measures from where the branch left it: what landed since is not this
// change (measured 12 Nov 2026: a branch five commits behind read 41 changed files reaching 763 tests for its own 7
// reaching 130).
const base = changeBase(args.includes("--base") ? (args[args.indexOf("--base") + 1] ?? "HEAD") : "HEAD");

const git = (...a: string[]) =>
	execFileSync("git", a, { encoding: "utf8", maxBuffer: 64 << 20 })
		.split("\n")
		.filter(Boolean);
const scope = changedScope(changedPaths(base).filter(file => existsSync(file)));
const changed = scope.files;
const sourceChanged = changed.filter(file => /^(?:src|e2e|resources|scripts)\//.test(file));

/** A file's changed lines against `base` in the new file (1-based); an untracked file is changed throughout. */
function changedLines(file: string): number[] {
	const hunks = git("diff", "-U0", base, "--", file).filter(line => line.startsWith("@@"));
	if (hunks.length === 0)
		return readFileSync(file, "utf8")
			.split("\n")
			.map((_, index) => index + 1);
	return hunks.flatMap(hunk => {
		const [, from, count] = /\+(\d+)(?:,(\d+))?/.exec(hunk) ?? [];
		const start = Number(from);
		const length = count === undefined ? 1 : Number(count);
		// A deletion (`+N,0`) sits between line N and N+1: both may close or open the rule it touched.
		return length === 0 ? [start, start + 1] : Array.from({ length }, (_, index) => start + index);
	});
}

/** The renderer's source files whose text names a class (`git grep`, tracked files). */
function rendererSourcesNaming(className: string): string[] {
	try {
		return git("grep", "-l", "-F", className, "--", "src/renderer/*.ts", "src/renderer/*.tsx");
	} catch {
		return [];
	}
}

const noE2e = flag("--no-e2e");
const specs = noE2e
	? []
	: specsFor(sourceChanged, {
			specs: new Map(
				readdirSync("e2e")
					.filter(name => name.endsWith(".e2e.ts"))
					.map(spec => [spec, readFileSync(path.join("e2e", spec), "utf8")]),
			),
			read: file => readFileSync(file, "utf8"),
			strings: en,
			changedLines: file => changedLines(file),
			usersOf: className => rendererSourcesNaming(className),
		});
const supportChanged = changed.some(file => /^e2e\/(?!.*\.e2e\.ts$)/.test(file));
const readers = changedReaders(base);
const changedSources = changed.filter(
	file => /^(?:src|resources|scripts)\//.test(file) && /\.[cm]?[jt]sx?$/.test(file),
);
const reached = reach(changed, sourceImports());
const tests = pickTests(changedSources, readers, reached);
const testsLine =
	tests.command === "related"
		? `the ${reached.related.length} test file(s) the change reaches`
		: `the change reaches ${reached.related.length} test files (over ${RELATED_CAP}); running the ${tests.files.length} that are changed, import a changed file or name one, and leaving ${tests.left} that reach it only through other files to CI's check (here: bunx vitest related --run ${changedSources.join(" ")})`;

if (flag("--list")) {
	console.log(`changed (${changed.length}):\n${changed.map(file => `  ${file}`).join("\n")}`);
	console.log(`tests naming them (${readers.length}):\n${readers.map(file => `  ${file}`).join("\n")}`);
	console.log(`vitest: ${testsLine}`);
	console.log(`specs (${specs.length}):\n${specs.map(spec => `  ${spec}`).join("\n")}`);
	process.exit(0);
}
if (changed.length === 0 && readers.length === 0) {
	console.log(`[check:changed] nothing changed against ${base}`);
	process.exit(0);
}

const biomeTargets = biomeFiles(changed);
const CHECKS: Array<readonly [string, string[]]> = [["types", ["bun", "run", "check:types"]]];
// biome.json ignores some of these (stylesheets): a change of only those is no failure.
if (biomeTargets.length > 0)
	CHECKS.push(["biome", ["bunx", "biome", "check", "--no-errors-on-unmatched", ...biomeTargets]]);
CHECKS.push(["surfaces", ["node", "scripts/lint-surfaces.mjs"]]);
// This branch's fix commits each change a test (or say `no-test: <reason>`), before CI refuses the push.
CHECKS.push(["fix-tests", ["bun", "scripts/lint-fix-tests.mjs"]]);
if (changed.some(file => CAPTURED_TABLE_INPUT.test(file)))
	CHECKS.push(["captured-tables", ["bun", "scripts/check-captured-tables.ts"]]);
if (scope.allTests) CHECKS.push(["vitest", ["bunx", "vitest", "run"]]);
else if (tests.files.length > 0) {
	CHECKS.push([
		"vitest",
		tests.command === "related"
			? ["bunx", "vitest", "related", "--run", "--passWithNoTests", ...tests.files]
			: ["bunx", "vitest", "run", "--passWithNoTests", ...tests.files],
	]);
	console.log(`[check:changed] vitest: ${testsLine}`);
}

const seconds = (ms: number) => `${(ms / 1000).toFixed(1)}s`;
console.log(`[check:changed] ${changed.length} changed file(s); ${CHECKS.map(([name]) => name).join(", ")}`);
// The static checks and vitest in one vitest slot (one after another on a one-heavy-slot machine); the build and
// Playwright take their own slots after.
const held = await acquireLock(["bun", "run", "check:changed"], { kind: "vitest", via: "check:changed" });
const started = performance.now();
const results = await runSteps(CHECKS, async ([name, command]): Promise<readonly [string, RunResult]> => {
	const result = await run(command, { capture: true, under: held });
	if (result.code !== 0)
		console.log(`\n[check:changed] ✗ ${name} (${describeExit(result)})\n${result.output.trimEnd()}\n`);
	console.log(`[check:changed] ${result.code === 0 ? "✓" : "✗"} ${name} ${seconds(result.ms)}`);
	return [name, result];
});
held.release(results.some(([, result]) => result.code !== 0) ? 1 : 0);
const failed = results.filter(([, result]) => result.code !== 0).map(([name]) => name);
if (failed.length > 0) {
	console.log(`[check:changed] FAILED: ${failed.join(", ")}`);
	process.exit(1);
}
// The picks here are a quick smoke pass by name and import, never a verdict: the full suites run on the branch's runner
// (the owner's rule: heavy checks run on GitHub's runners).
const VERDICT = "`bun scripts/ci-run.ts ci --ref <branch> -f batch=true` (full vitest, build, every OS)";
const verdictLine = (what: string) => `[check:changed] ${what}; a quick pick, not a verdict: the verdict is ${VERDICT}`;
if (supportChanged && specs.length === 0) {
	console.log(
		'[check:changed] e2e support files changed and they match no single spec, so no e2e ran here; the e2e verdict is `bun scripts/ci-run.ts e2e-nightly --ref <branch> -f specs="<specs>"` or the full nightly',
	);
}
if (specs.length === 0) {
	// App source, resources or a root build input can break the bundle (an import main cannot resolve, the bundle check)
	// without touching a spec's name. `--no-e2e` leaves the build to the branch's CI run, as it leaves the specs.
	if (scope.build && !noE2e) {
		console.log("[check:changed] build (a build input changed)");
		const build = await runLocked("build", ["bun", "run", "build"], { via: "check:changed" });
		if (build.code !== 0) process.exit(1);
	} else if (scope.build) console.log("[check:changed] build skipped (--no-e2e): CI's build job checks the bundle");
	console.log(verdictLine(`PASSED in ${seconds(performance.now() - started)} (no e2e spec picked by name)`));
	process.exit(0);
}
// A Playwright upgrade leaves its browsers to `playwright install`: say so in one line, here and after a failed run,
// instead of leaving it to every phone spec's launch error. Only a warning: a spec that imports a browser may skip.
const browsersOf = new Map(specs.map(spec => [spec, browsersNeeded(readFileSync(spec, "utf8"))]));
const browserNotice = missingBrowsersNotice(
	specs,
	browsersOf,
	await missingBrowsers([...new Set([...browsersOf.values()].flat())]),
);
if (browserNotice) console.log(`[check:changed] warning: ${browserNotice}`);
console.log(`[check:changed] build, then a smoke pick of ${specs.length} spec file(s) by name: ${specs.join(" ")}`);
const build = await runLocked("build", ["bun", "run", "build"], { via: "check:changed" });
if (build.code !== 0) process.exit(1);
// An opt-in spec (the responsive audit, a capture run) registers no test without its env: the specs exist, so
// "no tests found" means only that, never a pick gone wrong.
const e2e = await runLocked("playwright", ["bunx", "playwright", "test", "--pass-with-no-tests", ...specs], {
	via: "check:changed",
});
if (e2e.code !== 0 && browserNotice) console.log(`[check:changed] ${browserNotice}`);
// The parity sheet's spec registers nothing without its env, so picking it checks nothing: a change to the sheet or to
// the surfaces it captures runs every parity surface in one capture and again in reverse order (`bun run parity --
// --both-orders`, about 5.5 minutes), which fails when a surface leaves something behind for the one after it.
const parityOrder =
	e2e.code === 0 && specs.includes("e2e/parity.e2e.ts")
		? await run(["bun", "scripts/parity.ts", "--both-orders"])
		: undefined;
const ok = e2e.code === 0 && (parityOrder?.code ?? 0) === 0;
const outcome = `${ok ? "PASSED" : `FAILED: ${e2e.code !== 0 ? "playwright" : "parity order"}`} in ${seconds(performance.now() - started)}`;
console.log(ok ? verdictLine(outcome) : `[check:changed] ${outcome}`);
process.exit(ok ? 0 : 1);
