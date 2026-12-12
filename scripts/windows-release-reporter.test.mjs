import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import WindowsReleaseReporter, { verifyShards, windowsNotApplicable } from "./windows-release-reporter.mjs";

const rename =
	"e2e/bot-rename.e2e.ts › a bot renamed before its first chat updates its soul and signs a message on reopen";
const worker =
	"e2e/bots-remote.e2e.ts › a paired bot chat reopens its delegated worker in another repository without taking the human sibling";
const ordinaryParent =
	"e2e/remote-host-family.e2e.ts › a paired device reopens an ordinary host's saved child under its exact parent after reconnect, not its namesake";
const deletion = "e2e/bot-delete.e2e.ts › deleting a bot keeps only the handed session (desktop, en)";
const remoteCreation =
	"e2e/bot-create-remote.e2e.ts › creating a template bot writes only to the selected loopback profile (desktop, en)";
const mandatory = [rename, worker, ordinaryParent, deletion, remoteCreation];
const smoke = "e2e/feature.e2e.ts › @smoke another selected test";

function selected(name, statuses = ["passed"], expectedStatus = "passed", annotations = []) {
	const [file, title] = name.split(" › ");
	return {
		location: { file: fileURLToPath(new URL(`../${file}`, import.meta.url)) },
		title,
		expectedStatus,
		annotations,
		results: statuses.map(status => ({ status, duration: 0 })),
	};
}

const exceptions = () =>
	Array.from(windowsNotApplicable, ([name, description]) =>
		selected(name, ["skipped"], "skipped", [{ type: "skip", description }]),
	);

function report(tests, status = "passed") {
	vi.stubEnv("GITHUB_RUN_ID", "4567");
	const log = vi.spyOn(console, "log").mockImplementation(() => {});
	log.mockClear();
	const reporter = new WindowsReleaseReporter();
	reporter.onBegin({}, { allTests: () => tests });
	const verdict = reporter.onEnd({ status, startTime: new Date(0), duration: 1234 });
	return { status: verdict.status, output: log.mock.calls.map(([line]) => line).join("\n") };
}

beforeEach(() => {
	vi.stubEnv("GITHUB_STEP_SUMMARY", undefined);
	vi.stubEnv("MOMO_WINDOWS_REPORT", undefined);
});

afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllEnvs();
});

test("reports actual passes, Windows N/A and runner wall time separately", () => {
	const parent = selected(ordinaryParent);
	parent.results[0].duration = 317;
	const receipt = report([
		selected(rename),
		selected(worker),
		parent,
		selected(deletion),
		selected(remoteCreation),
		selected(smoke),
		...exceptions(),
	]);
	expect(receipt.status).toBe("passed");
	expect(receipt.output).toContain("6 passed, 3 N/A, 9 discovered");
	expect(receipt.output).toContain(`${ordinaryParent}: passed in 317 ms`);
	expect(receipt.output).toContain("Playwright wall time 1234 ms");
	for (const [name, reason] of windowsNotApplicable)
		expect(receipt.output).toContain(`N/A on Windows: ${name}: ${reason}`);
	expect(receipt.output).not.toContain("::error");
});

test.each(mandatory)("requires exact discovery of %s", missing => {
	const present = mandatory.filter(name => name !== missing).map(name => selected(name));
	const wrongFile = missing.replace(/^.*? › /, "e2e/other.e2e.ts › ");
	const { status, output } = report([
		...present,
		selected(`${missing} (another case)`),
		selected(wrongFile),
		...exceptions(),
	]);
	expect(status).toBe("failed");
	expect(output).toContain(`${missing}: missing from Playwright discovery`);
});

test.each(mandatory)("holds a skipped required scenario: %s", skipped => {
	const tests = mandatory.map(name => (name === skipped ? selected(name, ["skipped"], "skipped") : selected(name)));
	const { status, output } = report([...tests, ...exceptions()]);
	expect(status).toBe("failed");
	expect(output).toContain(`${skipped}: required a pass; expectedStatus=skipped, actual=skipped`);
});

test.each([
	[[], "passed", "not run"],
	[["skipped"], "skipped", "skipped"],
	[["interrupted"], "passed", "interrupted"],
	[["timedOut"], "passed", "timedOut"],
	[["failed"], "failed", "failed"],
	[["passed"], "failed", "passed"],
	[["failed", "passed"], "passed", "failed, passed"],
])("holds a selected test with attempts %j and expected status %s", (attempts, expected, actual) => {
	const { status, output } = report([
		...mandatory.map(name => selected(name)),
		selected(smoke, attempts, expected),
		...exceptions(),
	]);
	expect(status).toBe("failed");
	expect(output).toContain("::error title=Required Windows app set::run 4567");
	expect(output).toContain(`${smoke}: required a pass; expectedStatus=${expected}, actual=${actual}`);
});

test("holds a stale exception whether it passed, vanished or skipped for a new reason", () => {
	const [name] = windowsNotApplicable.keys();
	const tests = [...mandatory.map(name => selected(name)), ...exceptions().slice(1)];
	for (const receipt of [
		report(tests),
		report([...tests, selected(name)]),
		report([...tests, selected(name, ["skipped"], "skipped", [{ type: "skip", description: "different reason" }])]),
	]) {
		expect(receipt.status).toBe("failed");
		expect(receipt.output).toContain(name);
		expect(receipt.output).toContain("::error title=Required Windows app set::");
	}
});

test("escapes failure details into one annotation per test without masking Playwright's verdict", () => {
	const broken = selected(smoke, ["failed"]);
	broken.results[0].error = { message: "47%\r\n::warning::second line" };
	const tests = [...mandatory.map(name => selected(name)), broken, ...exceptions()];
	const { status, output } = report(tests, "interrupted");
	expect(status).toBe("interrupted");
	expect(output.match(/::error title=Required Windows app set::/g)).toHaveLength(1);
	expect(output).toContain("47%25%0D%0A::warning::second line");
	const passing = [...mandatory.map(name => selected(name)), ...exceptions()];
	expect(report(passing, "failed").status).toBe("failed");
});

function receipts() {
	const tests = [...mandatory.map(name => selected(name)), selected(smoke), ...exceptions()];
	const cases = tests.map((test, index) => ({
		name: [...mandatory, smoke, ...windowsNotApplicable.keys()][index],
		test: { ...test, id: String(index) },
	}));
	return [0, 1, 2].map(index => ({
		cases: cases.filter((_, i) => i % 3 === index),
		ids: cases.map(({ test }) => test.id),
		status: "passed",
		duration: 100 + index,
	}));
}

test("verifies all Windows cases across shards with the slowest wall time", () => {
	const log = vi.spyOn(console, "log").mockImplementation(() => {});
	expect(verifyShards(receipts()).status).toBe("passed");
	expect(log).toHaveBeenCalledWith(
		expect.stringContaining("6 passed, 3 N/A, 9 discovered; slowest shard Playwright wall time 102 ms"),
	);
});

test("refuses a missing shard, duplicate ID, or discovery drift on any runner", () => {
	const shards = receipts();
	expect(() => verifyShards(shards.slice(1))).toThrow("exactly once");
	expect(() => verifyShards([...shards, shards[0]])).toThrow("exactly once");
	shards[2].ids.push("unexecuted-smoke");
	expect(() => verifyShards(shards)).toThrow("exactly once");
});

test("a complete partition still requires all five scenarios, exact N/A reasons and a green runner", () => {
	vi.spyOn(console, "log").mockImplementation(() => {});
	const missing = receipts();
	missing[1].cases[0].name = "renamed";
	expect(verifyShards(missing).status).toBe("failed");
	const wrongSkip = receipts();
	wrongSkip[0].cases.at(-1).test.annotations[0].description = "changed guard";
	expect(verifyShards(wrongSkip).status).toBe("failed");
	const failed = receipts();
	failed[2].status = "failed";
	expect(verifyShards(failed).status).toBe("failed");
});
