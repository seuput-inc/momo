import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";
import web from "../../native/momo/crates/remote/src/web/desktop-policy.json";
import { AGENT_CONTROL_APP } from "../../src/shared/agent-control";
import { IPC_EVENTS } from "../../src/shared/ipc-types";

const crates = join(__dirname, "../../native/momo/crates");
const source = (path: string) => readFileSync(join(crates, path), "utf8");
const shell = source("tauri-shell/src/page_push.rs");
const allowed = [
	...shell
		.split("const CORE_BROADCASTS:")[1]
		.split("];")[0]
		.matchAll(/"([^"]+)"/g),
].map(m => m[1]);

// Inspect producers, not channel declarations. A Rust test fixture must never
// count as a publisher after the production call disappears.
function producers() {
	const broadcast = new Set<string>();
	const targeted = new Set<string>();
	const desktop = new Set<string>();
	const tabKeys = new Set<string>();
	for (const entry of readdirSync(crates, { withFileTypes: true })) {
		if (!entry.isDirectory()) continue;
		const name = entry.name;
		if (["shell", "shell-preview", "tauri-shell"].includes(name)) continue;
		const dir = join(crates, name, "src");
		for (const path of readdirSync(dir, { recursive: true, encoding: "utf8" })) {
			if (!path.endsWith(".rs") || /(?:^|[/\\_])tests?(?:[/\\_.]|$)/.test(path)) continue;
			const file = readFileSync(join(dir, path), "utf8");
			const pool = name === "core" && /^pool[/\\]/.test(path);
			if (!pool && !/broadcast|pages::send|item_feeds::send/.test(file)) continue;
			const code = file.split(/#\[cfg\(test\)\]\s*mod tests\s*\{/)[0].replace(/^\s*\/\/.*$/gm, "");
			if (pool) {
				for (const [, key] of code.matchAll(/\.send(?:_shown)?\(\s*[^,;]+,\s*"([A-Z_0-9]+)"\s*,/g))
					tabKeys.add(key);
			}
			const channel = (arg: string) => {
				if (arg.startsWith('"')) return arg.slice(1, -1);
				const value = code.match(new RegExp(`const ${arg}:\\s*&str\\s*=\\s*"([^"]+)"`))?.[1];
				if (!value) throw new Error(`Resolve channel ${arg} in ${name}/src/${path}`);
				return value;
			};
			for (const [call, arg] of code.matchAll(/\b(?:\w+::)*broadcast(?:_except)?\(\s*("[^"]+"|[A-Z_0-9]+)\s*,/g)) {
				const event = channel(arg);
				broadcast.add(event);
				if (call.includes("ipc::pages::")) desktop.add(event);
			}
			// SSH injects the broadcaster into the service, and its tests inject a recorder.
			if (code.includes("Arc::new(momo_remote::pages::broadcast)")) {
				for (const [, arg] of code.matchAll(/(?:\(self\.tell\)|\btell)\(\s*(SSH_\w+),/g))
					broadcast.add(channel(arg));
			}
			// A targeted push can select its windows inline, as in &app_windows(ctx, tab, event)?.
			const send = /pages::send\(\s*&(?:\[[^\]]+\]|[\w:]+(?:\([^();]*\)\??)?)\s*,\s*("[^"]+"|[A-Z_0-9]+)\s*,/g;
			for (const [, arg] of code.matchAll(send)) {
				targeted.add(channel(arg));
			}
			// Item and room feeds select either the calling window or one paired socket.
			if (/(?:item|room)_feeds\.rs$/.test(path)) {
				for (const [, arg] of code.matchAll(/\bsend\(\s*&viewer,\s*([A-Z_0-9]+),/g)) targeted.add(channel(arg));
			}
		}
	}
	return { broadcast, targeted, desktop, tabKeys };
}

it("admits exactly the broadcasts produced by the core and declares every page push", () => {
	const { broadcast, targeted, desktop, tabKeys } = producers();
	expect(targeted).toContain(AGENT_CONTROL_APP);
	expect(allowed.sort()).toEqual([...broadcast].sort());
	// Disk care and updates deliver their web copies separately. Pairing
	// administration, this computer's profiles and VM recipes stay local.
	const pairing = ["mobile-web:devices-changed", "mobile-web:device-connected", "mobile-web:pairing-request"];
	const local = ["profiles:changed", "vms:changed", "mobile-web:state", ...pairing];
	expect([...desktop].sort()).toEqual([...local, "disk-care:state", "updater:status"].sort());
	expect(web.channels.desktopOnly).toEqual(expect.arrayContaining(pairing));
	for (const name of web.channels.desktopOnly) expect(local).toContain(name);
	expect(source("core/src/hub/desktop.rs")).toMatch(/\.push\(\s*"web\.diskFullState"/);
	expect(web.channels.diskFull).toBe(IPC_EVENTS.DISK_FULL);
	expect(source("core/src/hub/desktop.rs")).toContain("use crate::pages::broadcast;");
	expect(source("core/src/server.rs")).toContain("broadcast: crate::pages::broadcast,");

	// The tab pool sends by IPC_EVENTS key over its numbered per-window stream.
	const turn = source("core/src/pool/turn.rs");
	const options = turn.split('"channels": {')[1].split("}")[0];
	const forward = turn.split('"forward": {')[1].split("}")[0];
	for (const [, key] of forward.matchAll(/"\w+":\s*"(\w+)"/g)) tabKeys.add(key);
	const mapped = new Set<string>();
	for (const [, key, value] of options.matchAll(/"(\w+)":\s*"([^"]+)"/g)) {
		mapped.add(key);
		expect(IPC_EVENTS).toHaveProperty(key, value);
		targeted.add(value);
	}
	expect(mapped).toEqual(tabKeys);
	// The shell validates disk-full filenames separately. Browser chrome
	// supplies its own menu and deep link events.
	expect(shell).toContain(`const DISK_FULL: &str = "${IPC_EVENTS.DISK_FULL}"`);
	const clients = [IPC_EVENTS.MENU_ACTION, IPC_EVENTS.DEEP_LINK];
	const emitted = new Set([...broadcast, ...targeted, IPC_EVENTS.DISK_FULL, ...clients]);
	const pushes = Object.entries(web.policy).filter(([, rule]) => rule.dir === "push");
	expect(pushes.map(([name]) => name).sort()).toEqual([...emitted].sort());
	expect(
		pushes
			.filter(([, rule]) => rule.mode === "client")
			.map(([name]) => name)
			.sort(),
	).toEqual(clients.sort());
});

it("relays each desktop frame and the private checkout wait over the paired tab link", () => {
	const turn = source("core/src/pool/turn.rs");
	const forward = turn.split('"forward": {')[1].split("}")[0];
	const keys = new Set(Array.from(forward.matchAll(/"\w+":\s*"(\w+)"/g), m => m[1]));
	const link = source("remote/src/remote/devices/tabs.rs");
	const routes = link.split("const FORWARDED:")[1].split("];")[0];
	const events = link.split("const TAB_EVENT_NAMES:")[1].split("];")[0];
	const pairs = [...routes.matchAll(/\("(\w+)", "(\w+)"\)/g)];
	expect(pairs.map(m => m[2]).sort()).toEqual([...keys].sort());
	expect(new Set(pairs.map(m => m[1])).size).toBe(pairs.length);
	for (const name of [...pairs.map(m => m[1]), "worktreeWait"]) expect(events).toContain(`"${name}"`);
	expect(source("core/src/pool/page.rs")).toContain("tabs::forwarded_event(key)");
	expect(source("core/src/pool/desktop_gui/repository.rs")).toContain('peer::emit(tab, "worktreeWait"');
	expect(link).toContain('"worktreeWait" => add("worktreeWait"');
	const listener = source("core/src/pool/listen.rs");
	for (const name of ["worktreeWait", "pageForward"]) expect(listener).toContain(`"${name}" =>`);
});

it("starts the native catalog watch and scopes remote changes to the connected device", () => {
	const desktop = source("core/src/hub/desktop.rs");
	expect(desktop.split("async fn open(self: &Arc<Self>)")[1].split("fn links(")[0]).toContain(
		".watch_desktop_catalogs(",
	);
	expect(source("core/src/hub/desktop/sessions.rs")).toMatch(
		/Some\("accounts"\) => broadcast\("remote:accounts-changed", json!\(\{"device":device\}\)\)/,
	);
});

it("requires the relevant device grants for shared account, file, settings and schedule pushes", () => {
	for (const [event, permission] of Object.entries({
		"accounts:changed": "workspace",
		"remote:accounts-changed": "workspace",
		"github-auth:state": "accounts-admin",
		"ssh-tools:state": "extensions-admin",
		"ssh-tools:prompt": "workspace",
		"orchestration:changed": "workspace",
		"fs:changed": "workspace",
		"prefs:changed": "workspace",
		"log:line": "workspace",
		"bridge-health:changed": "workspace",
		"remote:tailnet": "host-admin",
		"host-omp-update:state": "workspace",
		"schedules:state": "extensions-admin",
		"host-schedules:state": "extensions-admin",
	}))
		expect(web.policy).toHaveProperty(event, expect.objectContaining({ dir: "push", permission }));
});
