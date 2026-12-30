import { globSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";
import { pairedAccountRequest, REMOTE_ACCOUNTS } from "../../src/shared/account-channels";
import { createOmpApi } from "../../src/shared/omp-api";

const root = fileURLToPath(new URL("../../native/momo/crates/", import.meta.url));
const devices = "remote/src/remote/devices/";
const desktop = "core/src/hub/desktop/";
const workspace = "base/src/fs/workspace.rs";
const items = "agentctl/src/agentctl/service/work/items_feed.rs";
const folders = "core/src/pool/attachments.rs";

function source(file: string) {
	return readFileSync(root + file, "utf8")
		.split(/#\[cfg\(test\)\]\s*(?:pub\(super\)\s+)?mod tests\s*\{/)[0]
		.replace(/\/\/.*$/gm, "");
}
function captures(text: string, pattern: RegExp) {
	return Array.from(text.matchAll(pattern), m => m[1]);
}

// Resolve the wire constants shared by callers and the Rust match arms, so
// removing either a handler or an allowlist entry is observable independently.
const constants = new Map(
	[workspace, items, folders, ...["host_call", "host_view", "notices"].map(f => `${devices}${f}.rs`)].flatMap(file =>
		Array.from(source(file).matchAll(/const (\w+): &str = "([\w.]+)";/g), m => [m[1], m[2]] as const),
	),
);
// A host_call re-export belongs to items_feed. The same alias in another module cannot prove a dispatch.
const itemAliases = new Map<string, string>();
const hostReexport = /^pub use crate::remote::devices::host_call::([A-Z_]+) as ([A-Z_]+);$/gm;
for (const [, key, alias] of source(items).matchAll(hostReexport)) itemAliases.set(`items_feed::${alias}`, key);

function methods(code: string) {
	const resolved = code.replace(/\b(?:\w+::)+([A-Z_]+)\b/g, (name, key: string) => {
		const target = itemAliases.get(name) ?? key;
		return !target.endsWith("_EVENT") && constants.has(target) ? JSON.stringify(constants.get(target)) : name;
	});
	return captures(
		resolved,
		/"((?:host|workspace|fs|sessions|terminal|tabs?|macPermissions|launchProfile)\.[\w.]*\w)"/g,
	);
}

const routes = source(`${devices}routes.rs`);
const table = routes.split("const DESKTOP_METHODS:")[1].split("];")[0];
const registered = methods(table);
const machine = captures(
	source("core/src/omp/ipc.rs").split("host_machine::install(&[")[1].split("]);")[0],
	/\(\s*"([\w.]+)",/g,
);

// Reading every Rust source file on a cold external volume is fixture setup.
// Keep the contract assertions independent of the disk's seek time.
function nativeCalls() {
	const directCalls = new Set<string>();
	for (const file of globSync("*/src/**/*.rs", { cwd: root })) {
		if (/(?:^|[/\\_])tests?(?:[/\\._]|$)/.test(file)) continue;
		const code = source(file);
		if (!file.endsWith("host_call.rs") && !/host_call|\.peer\b|machine::request|\bpeer_or\b/.test(code)) continue;
		for (const name of captures(
			code,
			/\b(?:page_request|page_result|request|peer|peer_or|there|git_there)(?:::<\w+>)?\(\s*[^\n,]+,\s*"([\w.]+)"/g,
		))
			directCalls.add(name);
		for (const name of captures(code, /\brequest_in\(\s*[^,]+,\s*[^,]+,\s*"([\w.]+)"/g)) directCalls.add(name);
	}
	return directCalls;
}
const directCalls = nativeCalls();

it("binds the paired computer requests sent by the native clients exactly once", () => {
	expect(registered.length).toEqual(table.split(",").filter(entry => entry.trim()).length);
	const sent = new Set(directCalls);
	// remote_models formats the Some(account) branch first, then the global fallback.
	// Calls with an optional account can send either method. None only sends the global one.
	const models = source("core/src/models/ipc.rs");
	const remoteModels = models.split("async fn remote_models(")[1].split("\n}")[0];
	expect(remoteModels).toMatch(/host_call::page_request\(\s*host,\s*&method,/);
	const prefixes = captures(remoteModels, /format!\("([\w.]+)\{action\}"\)/g);
	expect(prefixes).toHaveLength(2);
	const [accountPrefix, globalPrefix] = prefixes;
	for (const [, action, account] of models.matchAll(/\bremote_models\(\s*&?\w+,\s*"(\w+)",\s*(\w+\??),/g)) {
		sent.add(globalPrefix + action);
		if (account !== "None") sent.add(accountPrefix + action);
	}
	// Operations selected from an enum, shared constant or dynamically built tab name.
	const tab = source(`${devices}tab.rs`);
	for (const name of captures(tab, /\.tab_method\("(\w+)"\)/g)) {
		sent.add(`tab.${name}`);
		sent.add(`host.item.${name}`);
	}
	for (const name of methods(tab)) if (name.startsWith("tab.") || name.startsWith("host.signIn.")) sent.add(name);
	for (const file of [
		workspace,
		items,
		"core/src/stats/paired_runs.rs",
		"core/src/ipc/fs/peer/download.rs",
		"core/src/ipc/fs/peer/upload.rs",
		"remote/src/remotebytes/ports.rs",
		`${devices}preview.rs`,
		"services/src/memsync/device.rs",
		"core/src/ipc/mac_permissions.rs",
	]) {
		for (const name of methods(source(file))) if (name !== "fs.uploadPeer") sent.add(name);
	}
	for (const name of captures(
		source("core/src/ipc/fs/mod.rs"),
		/peer_file_call\(\s*&ctx,\s*&device,\s*&tab_id,\s*"([^"]+)"/g,
	))
		sent.add(name);
	for (const file of ["agent/src/prefs/ipc.rs", "core/src/stats/ipc.rs"]) {
		for (const name of captures(source(file), /"((?:launchProfile|host\.modelSetup\.pick)\.\w+)"/g)) sent.add(name);
	}
	for (const [key, name] of constants) if (key.endsWith("_METHOD")) sent.add(name);
	// A folder's steps go through attachment_step(device, METHOD, ...), which has its own time limit.
	for (const key of captures(source(folders), /\battachment_step\(\s*&?\w+,\s*([A-Z_]+),/g))
		sent.add(constants.get(key) ?? key);
	// Managed workers bind the verdict to the link that delivered the challenge.
	for (const name of methods(source(`${devices}client.rs`))) if (name === "host.item.verdict") sent.add(name);
	// peer_delete selects the wire method before calling request(host, method, ...).
	const deletion = source("agentctl/src/sessions/ipc/lifecycle.rs").split("fn peer_delete(")[1].split("\n}")[0];
	for (const name of methods(deletion)) sent.add(name);
	// stored_transcript selects the wire method before calling request(device, method, ...).
	const stored = source("agentctl/src/sessions/ipc.rs").split("fn stored_transcript(")[1].split("\n}")[0];
	for (const name of methods(stored)) sent.add(name);
	// worktree_there selects the wire method before calling git_there(device, route, ...).
	const worktree = source("core/src/pool/desktop_control/callbacks.rs").split("fn worktree_there(")[1].split("\n}")[0];
	for (const name of methods(worktree)) sent.add(name);
	expect([...registered, ...machine].sort()).toEqual([...sent].sort());
});

it("keeps managed launches fenced through the worker's first command", () => {
	const callbacks = source("core/src/pool/desktop_control/callbacks.rs");
	const host = source(`${desktop}managed.rs`);
	const pool = source("core/src/pool/peer/item.rs");
	const client = source(`${devices}client.rs`);
	expect(callbacks).not.toContain('unsupported("a paired managed launch")');
	for (const name of ["fence", "backend", "accept", "worktree", "open", "start", "restart", "command", "verdict"])
		expect(registered.filter(method => method === `host.item.${name}`)).toHaveLength(1);
	expect(host).toContain('"peerItemReceipt"');
	expect(host).toContain('"ownerGrantsPeerItem"');
	expect(client).toMatch(/request_on\(\s*Some\(link\),\s*"host.item.verdict"/);
	expect(pool).toContain("check_peer_item(");
});

it("resolves the item query re-export only in its declaring module", () => {
	expect(methods("items_feed::PEER_QUERY => {}")).toEqual(["host.bots.itemsV2"]);
	expect(methods("other::PEER_QUERY => {}")).toEqual([]);
});

it("pairs each admitted desktop operation with its native host dispatch", () => {
	const rootHandler = source(`${desktop}web.rs`).split("fn peer_request(")[1];
	const prefixes = captures(rootHandler, /name\.starts_with\("([^"]+)"\)/g);
	const top = new Set(methods(rootHandler));
	for (const name of registered)
		expect(top.has(name) || prefixes.some(prefix => name.startsWith(prefix)), name).toBe(true);
	const handlers = new Set(
		methods(
			[
				rootHandler,
				source(`${desktop}bots.rs`),
				source(`${desktop}sessions.rs`).split("fn summary_push")[0],
				source(`${desktop}peer_services.rs`),
				source(`${desktop}managed.rs`),
				source("agentctl/src/sessions/ipc/peer.rs"),
				source("core/src/pool/peer.rs").split("async fn serve(")[1],
				source("core/src/pool/peer/preview.rs"),
				source("core/src/ipc/fs/peer.rs").split("pub(super) struct Peer")[0],
			].join("\n"),
		),
	);
	handlers.delete("fs.defaultWorkspace"); // Local core method called by workspace.default.
	const reads = new Map(Array.from(source(workspace).matchAll(/Self::(\w+) => "([\w.]+)"/g), m => [m[1], m[2]]));
	for (const kind of captures(source("core/src/ipc/fs/peer.rs"), /Read::(\w+)\b/g)) {
		const name = reads.get(kind);
		if (name) handlers.add(name);
	}
	expect(registered.slice().sort()).toEqual([...handlers].sort());
});

it("keeps device naming, sidebar and home binding exchanges on the early link router", () => {
	const early = captures(routes, /\b([A-Z_]+) => Some\(Self::\w+\)/g);
	const clients = [source(`${devices}naming.rs`), source(`${devices}section_order.rs`)].join("\n");
	const names = captures(clients, /\b(?:request\(|request_in\(self,\s*&device,\s*)([A-Z_]+),/g);
	const binding = source(`${devices}home_binding.rs`);
	names.push(...captures(binding, /\brequest_on\(Some\(link\),\s*([A-Z_]+),/g));
	expect(early.sort()).toEqual(names.sort());
	expect(early.length).toBeGreaterThan(0);
});

it("admits precisely the account operations emitted by a remote accountTarget", async () => {
	const sent: string[] = [];
	const api = createOmpApi({
		async invoke<T>(name: string, ...args: unknown[]) {
			expect(name).toBe(REMOTE_ACCOUNTS);
			sent.push(pairedAccountRequest(args[0]).channel);
			return undefined as T;
		},
		send: () => {
			throw new Error("Unexpected account send");
		},
		on: () => {
			throw new Error("Unexpected account subscription");
		},
	});
	async function visit(target: object) {
		for (const member of Object.values(target) as unknown[]) {
			if (typeof member === "function") await member();
			else if (member && typeof member === "object") await visit(member);
		}
	}
	await visit(api.accountTarget?.("peer") ?? {});
	const list = source(`${devices}host_call.rs`).split("const PAIRED_ACCOUNT_CHANNELS:")[1].split("];")[0];
	expect(captures(list, /"([\w:-]+)"/g).sort()).toEqual(sent.sort());
	// A bot's service accounts are read there, never changed.
	for (const [channel, action] of [
		["bot-connectors:command", "list"],
		["mail-accounts:command", "list"],
		["trackers:command", "state"],
	])
		for (const args of [[], [{ action: "remove" }], [{ action, id: "a" }]])
			expect(() => pairedAccountRequest({ channel, args }), channel).toThrow("Invalid paired account operation");
});
