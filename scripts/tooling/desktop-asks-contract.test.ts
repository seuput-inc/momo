import { globSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";

/*
 * The agent-control service asks its host by name (`HostPort.ask`/`tell`). The native desktop answers in
 * `core/src/pool/desktop_control/callbacks.rs`, whose fallback refuses an unknown name at run time only: the names the
 * cutover from the Node main process left without an answer broke silently. Every name the service sends has an answer
 * there, or stands below with the reason the desktop never sends it.
 */
const root = fileURLToPath(new URL("../../native/momo/crates/", import.meta.url));
const TESTS = /#\[cfg\(test\)\]\s*(?:pub(?:\([\w: ]+\))?\s+)?mod \w+\s*\{/;

function source(file: string): string {
	return (readFileSync(root + file, "utf8").split(TESTS)[0] ?? "").replace(/\/\/.*$/gm, "");
}
function rust(pattern: string): string[] {
	return globSync(pattern, { cwd: root }).filter(file => !/tests?\.rs$|[\\/]tests[\\/]/.test(file));
}

/** Asked only by a host without the desktop's own services (`caps.services` is not `desktop`): the test hosts. */
const OTHER_HOSTS = [
	"appPorts.getPref",
	"botHome",
	"botsCommand",
	"branchEvidence",
	"branchFacts",
	"itemHostBackend",
	"itemHostReady",
	"landing",
	"peerRequestOverride",
	"remoteItemsChange",
	"remoteItemsQuery",
	"schedules.command",
	"schedules.create",
];
/** Answered before the callbacks (`service/desktop.rs`). */
const ANSWERED_EARLIER = ["args.parse"];

it("answers every ask of the agent-control service on the native desktop", () => {
	const asked = new Set<string>();
	for (const file of rust("agentctl/src/agentctl/service/**/*.rs"))
		for (const [, name] of source(file).matchAll(
			/\.\s*(?:ask|tell)(?:_\w+)?(?:::<[^(]*>)?\(\s*(?:PORT,\s*)?"([\w.]+)"/g,
		))
			if (name) asked.add(name);
	expect(asked.size).toBeGreaterThan(40);

	const callbacks = source("core/src/pool/desktop_control/callbacks.rs");
	const dispatch = callbacks.slice(callbacks.indexOf("async fn dispatch("));
	const answered = new Set(Array.from(dispatch.matchAll(/"([\w.]+)"(?=[^;{}]*=>)/g), ([, name]) => name));
	const missing = [...asked].filter(name => !answered.has(name)).sort();
	expect(missing).toEqual([...OTHER_HOSTS, ...ANSWERED_EARLIER].sort());
});
