import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { stripVTControlCharacters } from "node:util";

const root = fileURLToPath(new URL("../", import.meta.url));
const ordinaryParent =
	"e2e/remote-host-family.e2e.ts › a paired device reopens an ordinary host's saved child under its exact parent after reconnect, not its namesake";
const required = [
	"e2e/bot-create-remote.e2e.ts › creating a template bot writes only to the selected loopback profile (desktop, en)",
	"e2e/bot-delete.e2e.ts › deleting a bot keeps only the handed session (desktop, en)",
	"e2e/bot-rename.e2e.ts › a bot renamed before its first chat updates its soul and signs a message on reopen",
	"e2e/bots-remote.e2e.ts › a paired bot chat reopens its delegated worker in another repository without taking the human sibling",
	ordinaryParent,
];

// Selected as N/A before execution. The existing Windows guard must still produce this exact skip, never a pass.
export const windowsNotApplicable = new Map([
	[
		"e2e/packaged-ai-memory.e2e.ts › @smoke macOS: the packaged app's first launch stages the shipped ai-memory, gets ready and creates its extension root",
		"the macOS package and its launchd service",
	],
	[
		"e2e/terminal.e2e.ts › @smoke real interactive terminal in light",
		"no installed stock omp natives on the Windows e2e runner",
	],
	[
		"e2e/web-tabs-relaunch.e2e.ts › @smoke A paired phone's tab comes back after the computer restarts (quit): one tab, the same session, no copy on the desktop",
		"the fake Tailscale is a shebang script run by bun",
	],
]);

export default class WindowsReleaseReporter {
	cases = [];

	onBegin(_config, suite) {
		this.cases = suite.allTests().map(test => {
			const name = `${relative(root, test.location.file).split(sep).join("/")} › ${test.title}`;
			return { test, name };
		});
	}

	onEnd(result) {
		const output = process.env.MOMO_WINDOWS_REPORT;
		if (output) {
			const cases = this.cases.map(({ test, name }) => ({
				name,
				test: {
					id: test.id,
					expectedStatus: test.expectedStatus,
					annotations: test.annotations,
					results: test.results.map(({ status, duration, error }) => ({
						status,
						duration,
						error: error && { message: error.message },
					})),
				},
			}));
			const ids = JSON.parse(readFileSync("smoke-ids.json", "utf8"));
			writeFileSync(output, JSON.stringify({ ids, cases, status: result.status, duration: result.duration }));
		}
		return verdict(this.cases, result, !output);
	}
}

function verdict(cases, result, complete) {
	const run = `run ${process.env.GITHUB_RUN_ID ?? "local"}, attempt ${process.env.GITHUB_RUN_ATTEMPT ?? 1}`;
	let held = false;
	const fail = message => {
		held = true;
		const escaped = stripVTControlCharacters(message)
			.replaceAll("%", "%25")
			.replaceAll("\r", "%0D")
			.replaceAll("\n", "%0A");
		console.log(`::error title=Required Windows app set::${run}: ${escaped}`);
	};
	const missing = new Set(complete ? [...required, ...windowsNotApplicable.keys()] : []);
	let passed = 0;
	let notApplicable = 0;
	for (const { test, name } of cases) {
		const na = windowsNotApplicable.get(name);
		missing.delete(name);
		const attempts = test.results;
		if (name === ordinaryParent) {
			for (const attempt of attempts) console.log(`${name}: ${attempt.status} in ${attempt.duration} ms`);
		}
		const statuses = attempts.map(attempt => attempt.status).join(", ") || "not run";
		const skip = test.annotations.find(annotation => annotation.type === "skip" || annotation.type === "fixme");
		if (
			na &&
			test.expectedStatus === "skipped" &&
			attempts.length === 1 &&
			statuses === "skipped" &&
			skip?.type === "skip" &&
			skip.description === na
		) {
			console.log(`N/A on Windows: ${name}: ${na}`);
			notApplicable++;
		} else if (
			!na &&
			test.expectedStatus === "passed" &&
			attempts.length &&
			attempts.every(attempt => attempt.status === "passed")
		) {
			passed++;
		} else {
			const detail = attempts.find(attempt => attempt.error)?.error.message ?? skip?.description;
			fail(
				`${name}: ${na ? `expected Windows N/A (${na})` : "required a pass"}; expectedStatus=${test.expectedStatus}, actual=${statuses}${detail ? `: ${detail}` : ""}`,
			);
		}
	}
	for (const name of missing) fail(`${name}: missing from Playwright discovery`);
	if (!held && result.status !== "passed") fail(`Playwright run ${result.status}`);
	const label = complete ? "Required Windows app set" : "Required Windows app set shard";
	const timing = result.merged ? "slowest shard Playwright wall time" : "Playwright wall time";
	const summary = `${label} (${run}): ${passed} passed, ${notApplicable} N/A, ${cases.length} discovered; ${timing} ${result.duration} ms; runner ${result.status}.`;
	console.log(summary);
	if (result.merged && process.env.GITHUB_STEP_SUMMARY)
		appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${summary} Gate ${held ? "failed" : "passed"}.\n`);
	return { status: held && result.status === "passed" ? "failed" : result.status };
}

// Compare against unfiltered shard discovery (--grep @smoke without --test-list) on every
// runner. Successful shards from an earlier attempt are reusable within this same run.
export function verifyShards(reports) {
	const cases = reports.flatMap(report => report.cases);
	const ids = cases.map(({ test }) => test.id).sort();
	if (
		!ids.length ||
		new Set(ids).size !== ids.length ||
		reports.some(report => !report.cases.length || JSON.stringify(report.ids) !== JSON.stringify(ids))
	) {
		throw new Error("Windows shards must cover every discovered @smoke ID exactly once");
	}
	const status = reports.every(report => report.status === "passed") ? "passed" : "failed";
	// Shards run concurrently. Report the slowest Playwright duration, not a sum across machines.
	const duration = Math.max(...reports.map(report => report.duration));
	return verdict(cases, { status, duration, merged: true }, true);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	const reports = Array.from({ length: Number(process.argv[3]) }, (_, index) =>
		JSON.parse(readFileSync(join(process.argv[2], `windows-report-${index + 1}.json`), "utf8")),
	);
	if (verifyShards(reports).status !== "passed") process.exitCode = 1;
}
