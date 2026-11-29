#!/usr/bin/env bun
// Runs TLC on a TLA+ spec and explains what it found: PASS or FAIL, distinct states and depth, and for a
// violation, deadlock or liveness failure the counterexample reduced to the variables that changed, with every
// step tied to code through `\* @code path:line` comments next to the actions in the spec.
//
//   bun tlc.ts <spec.tla> [--config X.cfg] [--matrix matrix.json] [--workers N|auto] [--jobs N] [--no-deadlock]
//              [--coverage] [--sany-only] [--out DIR] [--json FILE] [--code-root DIR] [--timeout SEC]
//              [--trace] [-- extra TLC args]
//   bun tlc.ts --from-log <tlc-output.txt> [--spec Spec.tla] [--json FILE]    (explain a saved TLC output)
//
// A run without --timeout stops after DEFAULT_TIMEOUT_SEC (10 minutes) with "timed out (no verdict)"; --timeout 0 means
// no limit. While TLC runs, its `Progress(...)` lines and a "still running" line are printed.
//
// Every TLC run is single-worker unless --workers says otherwise (so a counterexample is the shortest and the same each
// time). The runs of a matrix are independent and run in parallel processes, `--jobs N` at a time (default: half the
// cores, or MOMO_FORMAL_JOBS); their results are printed in matrix order.
//
// Exit: 0 PASS (every matrix run ended as expected), 1 a check ran and failed, 2 usage or a spec/config that does not
// parse, 3 UNAVAILABLE.
import fs from "node:fs";
import path from "node:path";
import { checkTags, extractTags, findCodeRoot, type TagProblem } from "./lib/code-tags";
import { type FindingsTraceRow, toFindingsTrace } from "./lib/findings";
import { readJson } from "./lib/json";
import { judge, type MatrixRun, matrixWarnings, parseMatrix } from "./lib/matrix";
import { defaultJobs, poolPromises } from "./lib/pool";
import { EXIT, Unavailable, UsageError } from "./lib/proc";
import { prepareTla, type TlaEnv } from "./lib/tla-env";
import {
	describeOutcome,
	formatStats,
	formatTrace,
	parseTlcOutput,
	reduceTrace,
	type TlcResult,
	type TraceRow,
} from "./lib/tlc-parse";
import { deadActions, definitionLoader, runSany, runTlc, type TlcRun, type TlcRunOptions } from "./lib/tlc-run";

/** A run with no `--timeout` ends after this long: an unbounded run looks like a hang and nobody can tell which. */
export const DEFAULT_TIMEOUT_SEC = 600;
/** Seconds of silence before "still running" is printed. */
const HEARTBEAT_SEC = 30;

export interface Args {
	spec?: string;
	config?: string;
	matrix?: string;
	workers?: string;
	jobs?: number;
	noDeadlock: boolean;
	coverage: boolean;
	sanyOnly: boolean;
	out?: string;
	json?: string;
	codeRoot?: string;
	timeoutSec?: number;
	trace: boolean;
	fromLog?: string;
	extra: string[];
}

const USAGE = [
	"usage: bun tlc.ts <spec.tla> [--config X.cfg] [--matrix file.json] [--workers N|auto] [--jobs N] [--no-deadlock]",
	"                   [--coverage] [--sany-only] [--out DIR] [--json FILE] [--code-root DIR] [--timeout SEC]",
	"                   [--trace] [-- extra TLC args]",
	"       bun tlc.ts --from-log <tlc-output.txt> [--spec Spec.tla] [--json FILE]",
].join("\n");

export function parseArgs(argv: string[]): Args {
	const args: Args = { noDeadlock: false, coverage: false, sanyOnly: false, trace: false, extra: [] };
	const value = (index: number, flag: string): string => {
		const next = argv[index + 1];
		if (next === undefined || next.startsWith("--")) throw new UsageError(`${flag} needs a value\n${USAGE}`);
		return next;
	};
	for (let i = 0; i < argv.length; i++) {
		const arg = argv[i] as string;
		if (arg === "--") {
			args.extra = argv.slice(i + 1);
			break;
		}
		if (arg === "--config") args.config = value(i++, arg);
		else if (arg === "--matrix") args.matrix = value(i++, arg);
		else if (arg === "--workers") args.workers = value(i++, arg);
		else if (arg === "--jobs") {
			const jobs = Number(value(i++, arg));
			if (!Number.isInteger(jobs) || jobs < 1) throw new UsageError("--jobs takes a positive integer");
			args.jobs = jobs;
		} else if (arg === "--out") args.out = value(i++, arg);
		else if (arg === "--json") args.json = value(i++, arg);
		else if (arg === "--code-root") args.codeRoot = value(i++, arg);
		else if (arg === "--from-log") args.fromLog = value(i++, arg);
		else if (arg === "--spec") args.spec = value(i++, arg);
		else if (arg === "--timeout") {
			const seconds = Number(value(i++, arg));
			if (!Number.isFinite(seconds) || seconds < 0)
				throw new UsageError(`--timeout needs a number of seconds (0 means no limit)`);
			args.timeoutSec = seconds;
		} else if (arg === "--no-deadlock") args.noDeadlock = true;
		else if (arg === "--coverage") args.coverage = true;
		else if (arg === "--sany-only") args.sanyOnly = true;
		else if (arg === "--trace") args.trace = true;
		else if (arg.startsWith("--")) throw new UsageError(`unknown option ${arg}\n${USAGE}`);
		else if (args.spec === undefined) args.spec = arg;
		else throw new UsageError(`unexpected argument ${arg}\n${USAGE}`);
	}
	if (args.workers !== undefined && args.workers !== "auto" && !/^[1-9]\d*$/.test(args.workers)) {
		throw new UsageError("--workers takes a positive integer or auto");
	}
	if (!args.spec && !args.fromLog) throw new UsageError(USAGE);
	if (args.matrix && args.config)
		throw new UsageError("--matrix and --config are exclusive: put the config in the matrix runs");
	return args;
}

interface RunReport {
	name?: string;
	config?: string;
	outcome: TlcResult["outcome"];
	property?: string;
	ok?: boolean;
	expect?: string;
	stats: TlcResult["stats"];
	durationMs?: number;
	/** The counterexample as `trace[]` of assets/findings.schema.json: paste it into a finding as it is. */
	trace: FindingsTraceRow[];
	/** The same states as `TraceRow`s (state number, step text, `code` list, `{from, to}` changes). */
	rows: TraceRow[];
	lasso?: TlcResult["lasso"];
	message?: string;
	/** TLC's `Warning:` lines. */
	warnings: string[];
	tlcVersion?: string;
	logPath?: string;
	deadActions?: string[];
}

function reportOf(result: TlcResult, rows: TraceRow[], extra: Partial<RunReport>): RunReport {
	return {
		...extra,
		outcome: result.outcome,
		...(result.property ? { property: result.property } : {}),
		stats: result.stats,
		trace: toFindingsTrace(rows),
		rows,
		...(result.tlcVersion ? { tlcVersion: result.tlcVersion } : {}),
		...(result.lasso ? { lasso: result.lasso } : {}),
		...(result.message ? { message: result.message } : {}),
		warnings: result.warnings,
	};
}

function printTags(problems: TagProblem[]): void {
	for (const problem of problems) {
		console.log(`WARN  @code ${path.basename(problem.file)}:${problem.tag.line}: ${problem.problem}`);
	}
}

function printFailure(result: TlcResult, rows: TraceRow[], text: string): void {
	const verdict =
		result.outcome === "invariant" ||
		result.outcome === "action" ||
		result.outcome === "temporal" ||
		result.outcome === "deadlock" ||
		result.outcome === "assert";
	if (result.outcome === "unsound") {
		console.log("  TLC found no counterexample, but its own warning says that is not what the config asks for.");
		console.log(
			"  This is a failure, not a pass: fix the config (INVARIANT for a state predicate, no SYMMETRY with liveness).",
		);
		if (result.message) console.log(`  ${result.message}`);
		return;
	}
	if (!verdict) {
		console.log(
			result.outcome === "parse-error"
				? "  The spec or the config could not be loaded, so nothing was checked."
				: "  No verdict about the model: TLC did not finish checking it.",
		);
		if (result.message) console.log(`  ${result.message}`);
	}
	if (rows.length > 0) {
		console.log(`Trace (${rows.length} states, shortest first):`);
		console.log(formatTrace(rows, result));
		return;
	}
	const detail = result.errors.length
		? result.errors
		: text
				.split(/\r?\n/)
				.filter(line => line.trim())
				.slice(-25);
	for (const line of detail.slice(0, 25)) console.log(`  ${line}`);
}

async function explainLog(args: Args): Promise<number> {
	const file = path.resolve(args.fromLog as string);
	let text: string;
	try {
		text = fs.readFileSync(file, "utf8");
	} catch (error) {
		throw new UsageError(`cannot read ${file}: ${error instanceof Error ? error.message : String(error)}`);
	}
	const result = parseTlcOutput(text);
	const rows = reduceTrace(result.trace, {
		outcome: result.outcome,
		...(args.spec ? { definitions: definitionLoader(args.spec) } : {}),
	});
	const verdict = result.outcome === "pass" ? "PASS" : "FAIL";
	console.log(`${verdict}  ${describeOutcome(result)}  (${formatStats(result.stats) || "no statistics in the log"})`);
	if (result.outcome !== "pass") printFailure(result, rows, text);
	if (args.json) fs.writeFileSync(args.json, `${JSON.stringify(reportOf(result, rows, {}), null, 2)}\n`);
	return result.outcome === "pass" ? EXIT.ok : EXIT.failed;
}

/**
 * SANY with `-error-codes` (parse and level-check, a semantic error such as an unresolved `-1` without
 * `EXTENDS Integers` included), then, when a config exists, TLC for one simulated step of depth 1: it loads the
 * config as a real run does and rejects an INVARIANT, PROPERTY or CONSTANT the spec does not define. A spec SANY
 * rejects or TLC cannot load exits 2 (bad input), like a parse error in a normal run.
 */
async function sanyOnly(tla: TlaEnv, spec: string, specDir: string, run: MatrixRun | undefined): Promise<number> {
	const name = path.basename(spec);
	const sany = await runSany(tla, spec);
	if (sany.spawnError) {
		console.log(`UNAVAILABLE  java could not be started: ${sany.spawnError}`);
		return EXIT.unavailable;
	}
	if (sany.code !== 0) {
		console.log(`FAIL  SANY found errors: ${name}`);
		console.log(
			sany.text
				.split(/\r?\n/)
				.filter(line => !/^(Parsing file|Semantic processing|Linting of)/.test(line) && line.trim())
				.slice(0, 40)
				.join("\n"),
		);
		return EXIT.usage;
	}
	const config = path.resolve(specDir, run?.config ?? `${path.basename(spec, ".tla")}.cfg`);
	if (!fs.existsSync(config)) {
		console.log(`PASS  SANY parsed and level-checked: ${name}`);
		console.log(
			"WARN  no config, so TLC's own load check did not run: the config's INVARIANT, PROPERTY and CONSTANT names were not checked against the spec. Add a config and rerun.",
		);
		return EXIT.ok;
	}
	const load = await runTlc({
		tla,
		spec,
		config,
		constants: run?.constants,
		workers: "1",
		deadlock: false,
		extraArgs: ["-simulate", "num=1", "-depth", "1"],
		timeoutMs: 60_000,
	});
	if (load.spawnError) {
		console.log(`UNAVAILABLE  java could not be started: ${load.spawnError}`);
		return EXIT.unavailable;
	}
	const { outcome } = load.result;
	if (outcome === "parse-error" || outcome === "error") {
		console.log(`FAIL  SANY passed but TLC rejects the spec or its config: ${name}`);
		console.log(`  ${load.result.message ?? load.result.errors[0] ?? "TLC could not load the model"}`);
		console.log(
			"  (usually the config names an INVARIANT, PROPERTY or CONSTANT the spec does not define: references/tlc-cli.md)",
		);
		return outcome === "parse-error" ? EXIT.usage : EXIT.failed;
	}
	console.log(`PASS  SANY parsed and level-checked, and TLC loads the model: ${name}`);
	if (outcome === "timeout") console.log("WARN  the TLC load check timed out after 60 s: only SANY's verdict stands");
	return EXIT.ok;
}

/** A run's time limit in ms: the given seconds, DEFAULT_TIMEOUT_SEC when none is given, no limit for 0. */
export function timeoutMsFor(seconds: number | undefined): number | undefined {
	const limit = seconds ?? DEFAULT_TIMEOUT_SEC;
	return limit === 0 ? undefined : limit * 1000;
}

/** The TLC options of one matrix run: its own settings, else the command line's. */
export function rowRunOptions(
	run: MatrixRun,
	spec: string,
	args: Pick<Args, "workers" | "noDeadlock" | "timeoutSec" | "extra" | "coverage">,
): Omit<TlcRunOptions, "tla" | "outDir" | "onProgress"> {
	return {
		spec,
		config: path.resolve(path.dirname(spec), run.config ?? `${path.basename(spec, ".tla")}.cfg`),
		constants: run.constants,
		workers: run.workers ?? args.workers,
		deadlock: run.deadlock === false || args.noDeadlock ? false : undefined,
		coverage: args.coverage,
		extraArgs: [...(run.args ?? []), ...args.extra],
		timeoutMs: timeoutMsFor(run.timeoutSec ?? args.timeoutSec),
	};
}

/**
 * Takes the place of running TLC: the finished runs come from verdicts recorded elsewhere (one CI job per run), and
 * everything else (the judging, the report, the exit code) stays this script's.
 */
export interface TlcReplay {
	/** The finished run for run `index` of the matrix; `undefined`: it never reported. */
	result(run: MatrixRun, index: number): TlcRun | undefined;
	/** The banner line the runs printed (`TLC (tla2tools release ...)  java ...  spec ...`), when a run recorded one. */
	banner(runs: MatrixRun[]): string | undefined;
}

function noVerdict(config: string): TlcRun {
	return {
		code: null,
		result: {
			outcome: "error",
			message: "no verdict was recorded for this run: its job did not finish",
			stats: {},
			trace: [],
			errors: [],
			warnings: [],
		},
		text: "",
		configUsed: config,
		durationMs: 0,
	};
}

export async function main(argv: string[], replay?: TlcReplay): Promise<number> {
	let args: Args;
	try {
		args = parseArgs(argv);
		if (args.fromLog) return await explainLog(args);
	} catch (error) {
		if (error instanceof UsageError) {
			console.error(error.message);
			return EXIT.usage;
		}
		throw error;
	}
	const spec = path.resolve(args.spec as string);
	if (!fs.existsSync(spec)) {
		console.error(`spec not found: ${spec}`);
		return EXIT.usage;
	}
	let runs: MatrixRun[];
	try {
		runs = args.matrix
			? parseMatrix(readJson(path.resolve(args.matrix)))
			: [
					{
						name: path.basename(args.config ?? `${path.basename(spec, ".tla")}.cfg`),
						expect: "pass",
						...(args.config
							? { config: fs.existsSync(path.resolve(args.config)) ? path.resolve(args.config) : args.config }
							: {}),
					},
				];
	} catch (error) {
		console.error(error instanceof Error ? error.message : String(error));
		return EXIT.usage;
	}
	const specDir = path.dirname(spec);
	for (const run of runs) {
		const config = path.resolve(specDir, run.config ?? `${path.basename(spec, ".tla")}.cfg`);
		if (!args.sanyOnly && !fs.existsSync(config)) {
			console.error(`config not found: ${config}`);
			return EXIT.usage;
		}
	}
	const codeRoot = args.codeRoot ? path.resolve(args.codeRoot) : findCodeRoot(specDir);
	let tla: TlaEnv | undefined;
	if (!replay) {
		try {
			tla = await prepareTla();
		} catch (error) {
			if (error instanceof Unavailable) {
				console.log(`UNAVAILABLE  TLC could not be prepared: ${error.message}`);
				console.log("  Report this check as not run. Install Java 11+ or retry with network access.");
				return EXIT.unavailable;
			}
			throw error;
		}
		if (args.sanyOnly) return sanyOnly(tla, spec, specDir, runs[0]);
	}
	for (const warning of matrixWarnings(args.matrix ? runs : [])) console.log(`WARN  ${warning}`);
	const definitions = definitionLoader(spec);
	printTags(checkTags(extractTags(fs.readFileSync(spec, "utf8")), spec, codeRoot));
	const banner = tla
		? `TLC (tla2tools release ${tla.tlaVersion})  java ${tla.javaMajor} (${tla.javaSource})  spec ${path.basename(spec)}`
		: replay?.banner(runs);
	if (banner) console.log(banner);
	let bannerShown = false;
	const reports: RunReport[] = [];
	let bad = 0;
	let badInput = false;
	// Independent runs go in parallel processes, each single-worker. A run that asks for several workers
	// (`--workers auto`) already uses the cores, so those run one after another unless --jobs says otherwise.
	const wide = runs.some(run => (run.workers ?? args.workers ?? "1") !== "1");
	const jobs = Math.min(runs.length, args.jobs ?? (wide && !process.env.MOMO_FORMAL_JOBS ? 1 : defaultJobs()));
	const started = replay
		? runs.map((run, index) =>
				Promise.resolve(
					replay.result(run, index) ??
						noVerdict(path.resolve(specDir, run.config ?? `${path.basename(spec, ".tla")}.cfg`)),
				),
			)
		: poolPromises(runs, jobs, async run => {
				if (!tla) throw new Error("TLC was not prepared");
				const runStarted = Date.now();
				let lastOutput = runStarted;
				const tag = jobs > 1 ? `[${run.name}] ` : "";
				const heartbeat = setInterval(() => {
					if (Date.now() - lastOutput < HEARTBEAT_SEC * 1000) return;
					lastOutput = Date.now();
					console.log(`  ... ${run.name} still running (${Math.round((Date.now() - runStarted) / 1000)} s)`);
				}, 5000);
				return runTlc({
					tla,
					...rowRunOptions(run, spec, args),
					outDir: args.out ? path.resolve(args.out) : undefined,
					onProgress: line => {
						// TLC prints one last Progress line when a short run ends: noise unless the run took a while.
						if (Date.now() - runStarted < 10_000) return;
						lastOutput = Date.now();
						console.log(`  ${tag}${line}`);
					},
				}).finally(() => clearInterval(heartbeat));
			});
	// Results are printed in matrix order, whichever run finishes first.
	for (const [index, run] of runs.entries()) {
		const tlcRun = await (started[index] as Promise<TlcRun>);
		if (tlcRun.spawnError) {
			console.log(`UNAVAILABLE  java could not be started: ${tlcRun.spawnError}`);
			return EXIT.unavailable;
		}
		const { result } = tlcRun;
		if (!bannerShown && result.tlcVersion) {
			bannerShown = true;
			console.log(`  TLC reports itself as version ${result.tlcVersion}`);
		}
		if (result.outcome === "timeout") {
			const limit = run.timeoutSec ?? args.timeoutSec ?? DEFAULT_TIMEOUT_SEC;
			result.message = `stopped after ${limit} s without a verdict${args.timeoutSec === undefined && run.timeoutSec === undefined ? " (the default limit)" : ""}: raise --timeout SEC, use --timeout 0 for no limit, or shrink the bounds`;
		}
		const rows = reduceTrace(result.trace, { definitions, outcome: result.outcome });
		const seconds = (tlcRun.durationMs / 1000).toFixed(1);
		const stats = formatStats(result.stats);
		const dead = args.coverage ? deadActions(tlcRun.text) : undefined;
		const judged = judge(run, result);
		const matrixMode = Boolean(args.matrix);
		if (!matrixMode) {
			console.log(
				`${result.outcome === "pass" ? "PASS" : "FAIL"}  ${describeOutcome(result)}  (${stats || "no statistics"}, ${seconds}s${tlcRun.cached ? ", cached" : ""})`,
			);
			if (result.outcome !== "pass") printFailure(result, rows, tlcRun.text);
		} else {
			const label = judged.ok ? "ok  " : "FAIL";
			console.log(
				`${label}  ${run.name}: ${judged.reason}  (${stats || "no statistics"}, ${seconds}s${tlcRun.cached ? ", cached" : ""})`,
			);
			if (!judged.ok || args.trace) {
				if (result.outcome !== "pass") printFailure(result, rows, tlcRun.text);
			}
		}
		// An unsound verdict already printed the warning that made it unsound.
		for (const warning of result.warnings) {
			if (result.outcome !== "unsound" || !result.message?.includes(warning)) console.log(`WARN  ${warning}`);
		}
		if (dead?.length)
			console.log(`WARN  actions never enabled (0 states generated; dead code in the model?): ${dead.join(", ")}`);
		if (tlcRun.logPath) console.log(`log: ${tlcRun.logPath}`);
		if (!judged.ok) bad++;
		if (result.outcome === "parse-error") badInput = true;
		reports.push(
			reportOf(result, rows, {
				name: run.name,
				config: path.relative(specDir, tlcRun.configUsed),
				ok: judged.ok,
				expect: run.expect,
				durationMs: tlcRun.durationMs,
				...(tlcRun.logPath ? { logPath: tlcRun.logPath } : {}),
				...(dead ? { deadActions: dead } : {}),
			}),
		);
	}
	if (args.matrix) {
		console.log(
			bad === 0
				? `PASS  matrix: all ${runs.length} runs ended as expected`
				: `FAIL  matrix: ${bad} of ${runs.length} runs did not end as expected`,
		);
	}
	if (args.json) {
		fs.writeFileSync(
			path.resolve(args.json),
			`${JSON.stringify(args.matrix ? { spec, runs: reports } : { spec, ...reports[0] }, null, 2)}\n`,
		);
	}
	// A spec or config that does not load is bad input (exit 2), not a failed check.
	if (badInput) return EXIT.usage;
	return bad === 0 ? EXIT.ok : EXIT.failed;
}

if (import.meta.main) process.exit(await main(process.argv.slice(2)));
