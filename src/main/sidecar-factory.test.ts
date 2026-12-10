import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it, vi } from "vitest";
import type { AutoTitleSettings } from "../../resources/gui-bridge/modes/auto-title-contracts";
import type { NextPromptSettings } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import { ipcBackendsEqual } from "../shared/account-channels";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import { BridgeHealth } from "./bridge-health";
import { setControlEndpoint } from "./control-socket/env";
import { SessionKindStore } from "./session-kinds";
import type { SidecarOptions } from "./sidecar";
import { freshPeerTabBackend, freshWorkerBackend, localSidecarFactory } from "./sidecar-factory";
import type { BotLaunch } from "./sidecar-types";

const ALWAYS = [
	"-e",
	path.join("/builtin", "formal"),
	"-e",
	path.join("/builtin", "interfaces"),
	"-e",
	path.join("/builtin", "matt"),
	"-e",
	path.join("/bridge", "ponytail.ts"),
];
const created = vi.hoisted(() => [] as SidecarOptions[]);
const sidecars = vi.hoisted(() => [] as Array<{ listeners: Map<string, Array<(arg: unknown) => void>> }>);

// The factory only builds options; what a SidecarManager does with them is sidecar.test.ts's.
vi.mock("./sidecar", () => ({
	SidecarManager: class {
		readonly listeners = new Map<string, Array<(arg: unknown) => void>>();
		constructor(options: SidecarOptions) {
			created.push(options);
			sidecars.push(this);
		}
		on(event: string, listener: (arg: unknown) => void): this {
			this.listeners.set(event, [...(this.listeners.get(event) ?? []), listener]);
			return this;
		}
	},
}));
// i18n opens the Electron prefs store on import.
vi.mock("./i18n", () => ({ ompFailureText: (reason: string) => reason }));
vi.mock("electron", () => ({ app: {} }));

describe("localSidecarFactory", () => {
	it("isolates the local bot launch while ordinary and hosted tabs keep their launch profile", async () => {
		let stored: string[] = ["--no-rules"];
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			delegationPref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => stored,
		});

		create("/w/alpha", "agent", false);
		create("/w/alpha", "agent", true, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
		expect(created).toHaveLength(2);
		for (const options of created) {
			// Read per spawn, not captured at creation.
			stored = ["--no-rules"];
			expect(options.launchFlags?.("/w/alpha")).toEqual(["--no-rules"]);
			stored = [];
			expect(options.botChatId).toBeUndefined();
			expect(options.launchFlags?.("/w/alpha")).toEqual([]);
		}
		const launch = { botChatId: "bot", botChatPort: 8, botChatSessionPath: "/s/home" };
		create("/w/alpha", "agent", false, undefined, false, launch);
		const bot = created.at(-1);
		expect(bot).toMatchObject(launch);
		expect(await bot?.sessionFree?.("/s/home")).toBe("owned");
		expect(() => create("/w/alpha", "agent", false, undefined, true, launch)).toThrow();
		expect(() =>
			create("/w/alpha", "agent", false, { deviceId: "p", name: "P", hostName: "H" }, false, launch),
		).toThrow();
	});

	it("hands every tab the prompt-suggestion switches, read per use, so a hosted tab follows this machine's pref", () => {
		let stored: NextPromptSettings = { suggestions: true, inline: true };
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => stored,
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
		});

		create("/w/alpha", "agent", false);
		create("/w/alpha", "agent", true, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
		expect(created).toHaveLength(2);
		for (const options of created) {
			expect(options.nextPrompt?.()).toEqual({ suggestions: true, inline: true });
			stored = { suggestions: true, inline: false };
			expect(options.nextPrompt?.()).toEqual({ suggestions: true, inline: false });
			stored = { suggestions: true, inline: true };
		}
	});

	it("hands every tab the automatic-title switches, read per use, so a hosted tab follows this machine's pref", () => {
		let stored: AutoTitleSettings = { enabled: true, evolve: true, suppressed: false };
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => stored,
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
		});

		create("/w/alpha", "agent", false);
		create("/w/alpha", "agent", true, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
		expect(created).toHaveLength(2);
		for (const options of created) {
			expect(options.autoTitle?.()).toEqual({ enabled: true, evolve: true, suppressed: false });
			stored = { enabled: true, evolve: false, suppressed: false };
			expect(options.autoTitle?.()).toEqual({ enabled: true, evolve: false, suppressed: false });
			stored = { enabled: true, evolve: true, suppressed: false };
		}
	});

	it("hands every tab the judge-assist switch, read per use, so a hosted tab follows this machine's pref", () => {
		let stored = true;
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => stored,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
		});

		create("/w/alpha", "agent", false);
		create("/w/alpha", "agent", true, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
		expect(created).toHaveLength(2);
		for (const options of created) {
			stored = true;
			expect(options.judgeAssist?.()).toBe(true);
			stored = false;
			expect(options.judgeAssist?.()).toBe(false);
		}
	});

	it("tells only this computer's own tabs where the control socket is; a paired device's or the phone page's tab is told it is off", () => {
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			wslProfile: "/profile",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
		});
		setControlEndpoint({ socket: "/s/control.sock", dir: "/s" });
		try {
			create("/w/alpha", "agent", false);
			create("/w/alpha", "agent", false, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
			create("/w/alpha", "agent", false, undefined, true);
			const [own, device, phone] = created.map(options => options.controlEnv?.());
			expect(own).toEqual({
				MOMO_CLI_COMMAND: expect.stringMatching(/momo(?:\.exe)?$/),
				MOMO_SOCKET: "/s/control.sock",
				MOMO_CONTROL_DIR: "/s",
			});
			// A paired device's tab and the phone page's drive this computer's `momo` CLI as its own do (item 216).
			expect(device).toEqual(own);
			expect(phone).toEqual(own);
			const tag = created[0]?.wslProject?.tabTag;
			expect(tag).toHaveLength(32);
			expect(created[1]?.wslProject).toBeUndefined();
			expect(created[2]?.wslProject).toBeUndefined();
			create("/w/alpha", "agent", true, undefined, false, undefined, undefined, undefined, tag);
			expect(created[3]?.wslProject).toMatchObject({ tabTag: tag, resumePending: true });
			create("/w/alpha", "agent", true, undefined, false, undefined, undefined, undefined, null);
			expect(created[4]?.wslProject).toBeUndefined();
		} finally {
			setControlEndpoint(null);
		}
	});

	it.each([
		[undefined, "agent", true, "1"],
		[true, "agent", true, "1"],
		[true, "chat", true, "0"],
		[false, "agent", false, "0"],
	] as const)("loads the pstack pack only while the switch is on (pref %s, %s)", async (stored, kind, on, flag) => {
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			pstackPref: () => stored,
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
		});
		create("/w/alpha", kind, false);
		const mcp = await created[0]?.builtinMcp?.();
		expect(mcp?.args).toEqual([...(on ? ["-e", path.join("/builtin", "pstack")] : []), ...ALWAYS]);
		expect(mcp?.env).toEqual({ MOMO_PSTACK: flag, MOMO_ECC: "0", PONYTAIL_DEFAULT_MODE: "full" });
	});

	it.each([
		[undefined, "agent", true, "1"],
		[true, "chat", true, "0"],
		[false, "agent", false, "0"],
		[false, "chat", false, "0"],
	] as const)(
		"loads the ECC root only while its switch is on, its hint for a project (pref %s, %s)",
		async (stored, kind, on, flag) => {
			created.length = 0;
			const create = localSidecarFactory({
				bridgeDir: "/bridge",
				builtinDir: "/builtin",
				eccPref: () => stored,
				proxyEnv: async () => ({}),
				bridgeHealth: new BridgeHealth(() => {}),
				sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
				replyLanguagePref: () => undefined,
				userProfilePref: () => undefined,
				nextPromptPrefs: () => ({ suggestions: true, inline: true }),
				autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
				judgeAssistPref: () => true,
				delegationPref: () => undefined,
				accountRotationPref: () => undefined,
				accountRotationLedger: "/ledger.json",
				launchFlags: () => [],
			});
			create("/w/alpha", kind, false);
			const mcp = await created[0]?.builtinMcp?.();
			expect(mcp?.args).toEqual([...(on ? ["-e", path.join("/builtin", "ecc")] : []), ...ALWAYS]);
			expect(mcp?.env).toEqual({ MOMO_PSTACK: "0", MOMO_ECC: flag, PONYTAIL_DEFAULT_MODE: "full" });
		},
	);

	it("hands every spawn ai-memory's extension root while memory is on, read at each spawn (tabs and hosted tabs alike)", async () => {
		let args: string[] = ["-e", "/ud/ai-memory/omp-ext"];
		const asked: string[] = [];
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			aiMemoryExtensionArgs: async cwd => {
				asked.push(cwd);
				return args;
			},
		});

		create("/w/alpha", "agent", false);
		create("/w/alpha", "agent", true, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
		for (const options of created) {
			expect((await options.builtinMcp?.())?.args).toEqual([...ALWAYS, "-e", "/ud/ai-memory/omp-ext"]);
			args = [];
			expect((await options.builtinMcp?.())?.args).toEqual(ALWAYS);
			args = ["-e", "/ud/ai-memory/omp-ext"];
		}
		// The extension flags depend on the folder (a project's own disabled list), so each spawn names its own.
		expect(asked).toEqual(Array(asked.length).fill("/w/alpha"));
		expect(asked.length).toBeGreaterThan(0);
	});

	it("hands the hub address and credentials only to spawns that mount memory", async () => {
		let memory: string[] = [];
		const hub = { MOMO_MCP_HUB: "http://127.0.0.1:7", MOMO_MCP_AUTH: "Bearer s" };
		const mcpHubEnv = vi.fn(async () => hub);
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			mcpHubEnv,
			aiMemoryExtensionArgs: async () => memory,
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
		});
		create("/w/alpha", "agent", false);
		const [options] = created;

		const off = await options?.builtinMcp?.();
		expect(off?.args).toEqual(ALWAYS);
		expect(off?.env).not.toHaveProperty("MOMO_MCP_HUB");
		expect(off?.env).not.toHaveProperty("MOMO_MCP_AUTH");
		expect(mcpHubEnv).not.toHaveBeenCalled();
		memory = ["-e", "/ud/ai-memory/omp-ext"];
		expect((await options?.builtinMcp?.())?.env).toMatchObject(hub);
		expect(mcpHubEnv).toHaveBeenCalledTimes(1);
	});

	it("hands a spawn in a bot's folder its owner's flags and host MCP scope, read at each spawn", async () => {
		let launch: BotLaunch = { args: ["--approval-mode", "always-ask"], env: { MOMO_BOT_HOST_MCP: "[]" } };
		const asked: string[] = [];
		created.length = 0;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			botLaunch: async cwd => {
				asked.push(cwd);
				return launch;
			},
		});
		create("/bots/scout", "agent", false);
		const [options] = created;
		const first = await options?.builtinMcp?.();
		expect(first?.args).toEqual([...ALWAYS, "--approval-mode", "always-ask"]);
		expect(first?.env).toMatchObject({ MOMO_BOT_HOST_MCP: "[]" });
		launch = { args: [], env: { MOMO_BOT_HOST_MCP: '["linear"]' } };
		expect((await options?.builtinMcp?.())?.env).toMatchObject({ MOMO_BOT_HOST_MCP: '["linear"]' });
		launch = { args: [], env: {} };
		expect((await options?.builtinMcp?.())?.env).not.toHaveProperty("MOMO_BOT_HOST_MCP");
		expect(asked).toEqual(["/bots/scout", "/bots/scout", "/bots/scout"]);
	});

	it("mounts agent-desktop on every tab it spawns, hosted ones included, only while it is picked and present, read per spawn", async () => {
		const tools = fs.mkdtempSync(path.join(os.tmpdir(), "momo-factory-tools-"));
		const bundle = path.join(tools, "bundle");
		try {
			let pick: unknown;
			const create = localSidecarFactory({
				bridgeDir: "/bridge",
				builtinDir: "/builtin",
				proxyEnv: async () => ({}),
				bridgeHealth: new BridgeHealth(() => {}),
				sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
				replyLanguagePref: () => undefined,
				userProfilePref: () => undefined,
				nextPromptPrefs: () => ({ suggestions: true, inline: true }),
				autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
				judgeAssistPref: () => true,
				delegationPref: () => undefined,
				accountRotationPref: () => undefined,
				accountRotationLedger: "/ledger.json",
				launchFlags: () => [],
				computerUse: { pref: () => pick, toolsDir: tools, bundleDir: bundle, platform: "darwin" },
			});
			created.length = 0;
			create("/w/alpha", "agent", false);
			create("/w/alpha", "agent", true, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
			const executable = path.join(bundle, "agent-desktop");

			// Picked (the default), with no managed copy and no bundled one (a dev run): nothing mounted, the bridge is told.
			for (const options of created) {
				const missing = await options.builtinMcp?.();
				expect(missing?.args).toEqual(ALWAYS);
				expect(missing?.env).toMatchObject({ MOMO_COMPUTER_USE: "missing" });
				expect(missing?.env).not.toHaveProperty("MOMO_AGENT_DESKTOP");
			}

			fs.mkdirSync(bundle, { recursive: true });
			fs.writeFileSync(executable, "");
			fs.writeFileSync(path.join(bundle, "agent-desktop.build.json"), JSON.stringify({ version: "1.2.0" }));
			for (const options of created) {
				const mounted = await options.builtinMcp?.();
				expect(mounted?.args).toEqual(["-e", path.join("/builtin", "agent-desktop"), ...ALWAYS]);
				expect(mounted?.env).toMatchObject({
					MOMO_COMPUTER_USE: "agent-desktop",
					MOMO_AGENT_DESKTOP: executable,
				});
			}

			pick = "builtin";
			for (const options of created) {
				const builtin = await options.builtinMcp?.();
				expect(builtin?.args).toEqual(ALWAYS);
				expect(builtin?.env).toMatchObject({ MOMO_COMPUTER_USE: "builtin" });
			}
		} finally {
			fs.rmSync(tools, { recursive: true, force: true });
		}
	});

	it("wakes the shared-checkout pass on the bridge's checkout_files frame of any tab, and on no other frame", () => {
		const wakes: string[] = [];
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			checkoutFiles: owner => wakes.push(owner === sidecars.at(-1) ? "pass" : "other"),
		});
		const emitFrame = (type: string) => {
			for (const listener of sidecars.at(-1)?.listeners.get("frame") ?? []) listener({ type });
		};
		create("/w/alpha", "agent", false);
		emitFrame("message_update");
		expect(wakes).toEqual([]);
		emitFrame("checkout_files");
		create("/w/alpha", "agent", true, { deviceId: "peer-1", name: "Laptop", hostName: "Desk" });
		emitFrame("checkout_files");
		expect(wakes).toEqual(["pass", "pass"]);
	});

	it("R15: a tab that is not new (a stored conversation, a folder opened on Momo) runs under the OMP account", () => {
		const ompSel = {
			accountId: "acc_omp",
			backend: { kind: "omp" as const },
			modelSpec: "",
			subProvider: null,
			env: {},
		};
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-r15.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			defaultCoordinatorSelection: () => ({
				accountId: "acc_claude",
				backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
				modelSpec: "claude-sonnet-4-6",
				subProvider: null,
				env: {},
			}),
			defaultSelectionFor: backend => (backend.kind === "omp" ? ompSel : undefined),
		});
		create("/w/opened-folder", "agent", false);
		const opened = created.at(-1);
		expect(opened?.accountId).toBe("acc_omp");
		// The conversation keeps its own model.
		expect(opened?.model).toBeUndefined();
		create("/w/new-tab", "agent", true);
		expect(created.at(-1)?.accountId).toBe("acc_claude");
	});

	it("a new bot chat inherits the Coordinator while restored chats keep their backend and saved account", () => {
		const ompSel = {
			accountId: "acc_omp",
			backend: { kind: "omp" as const },
			modelSpec: "",
			subProvider: null,
			env: {},
		};
		const direct = { kind: "direct_api" as const, provider: "anthropic" as const };
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-bot-account.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			defaultCoordinatorSelection: () => ({
				accountId: "acc_claude",
				backend: { kind: "provider_cli" as const, provider: "claude_code" as const },
				modelSpec: "claude-sonnet-4-6",
				subProvider: null,
				env: {},
			}),
			defaultSelectionFor: backend =>
				backend.kind === "omp"
					? ompSel
					: { accountId: "acc_direct", backend, modelSpec: "claude-sonnet-4-6", subProvider: null, env: {} },
			resolveAccountSelection: ref => ({ ...ompSel, accountId: ref.accountId }),
		});
		const launch = { botChatId: "bot", botChatPort: 8, botChatSessionPath: "/s/home" };
		create("/w/bot", "agent", true, undefined, false, { botChatId: "bot", botChatPort: 8 });
		expect(created.at(-1)).toMatchObject({
			accountId: "acc_claude",
			backend: { kind: "provider_cli", provider: "claude_code" },
			model: "claude-sonnet-4-6",
		});
		create("/w/bot", "agent", false, undefined, false, launch);
		expect(created.at(-1)?.accountId).toBe("acc_omp");
		expect(created.at(-1)?.model).toBeUndefined();
		create("/w/bot", "agent", false, undefined, false, launch, undefined, undefined, undefined, direct);
		expect(created.at(-1)?.accountId).toBe("acc_direct");
		const saved = { accountId: "acc_saved" };
		create(
			"/w/bot",
			"agent",
			false,
			undefined,
			false,
			launch,
			undefined,
			undefined,
			undefined,
			undefined,
			undefined,
			saved,
		);
		expect(created.at(-1)?.accountId).toBe("acc_saved");
	});

	it.each([
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "provider_cli", provider: "antigravity" },
		{ kind: "direct_api", provider: "anthropic" },
	] as const)("a bot or saved stock chat waits at zero accounts and recovers with $provider", coordinator => {
		const direct = { kind: "direct_api" as const, provider: "anthropic" as const };
		let hasAccounts = false;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-bot-no-omp.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => hasAccounts,
			defaultCoordinatorSelection: () => ({
				accountId: "acc_coordinator",
				backend: coordinator,
				modelSpec: "claude-sonnet-4-6",
				subProvider: null,
				env: {},
			}),
			// A named Direct API backend has its own account.
			defaultSelectionFor: backend =>
				backend.kind === "direct_api"
					? { accountId: "acc_direct", backend, modelSpec: "claude-sonnet-4-6", subProvider: null, env: {} }
					: undefined,
		});
		const launch = { botChatId: "bot", botChatPort: 8, botChatSessionPath: "/s/home" };
		const bot = (named?: typeof direct) => {
			create("/w/bot", "agent", true, undefined, false, launch, undefined, undefined, undefined, named);
			return created.at(-1);
		};
		// 0 enabled accounts (the Account-First gate): the chat waits for one, keeping the backend it names.
		for (const named of [undefined, direct]) {
			const chat = bot(named);
			expect(chat?.deferUntilAccount).toBe(true);
			expect(chat?.accountId).toBeUndefined();
			expect(chat?.model).toBeUndefined();
			expect(chat?.backend).toEqual(named);
		}
		hasAccounts = true;
		for (const [fresh, botLaunch, oldBackend, saved] of [
			[true, launch, undefined, undefined],
			[false, launch, { kind: "omp" }, { accountId: "removed" }],
			[false, undefined, { kind: "omp" }, undefined],
			[false, undefined, undefined, undefined],
		] as const) {
			create(
				"/w/bot",
				"agent",
				fresh,
				undefined,
				false,
				botLaunch,
				undefined,
				undefined,
				undefined,
				oldBackend,
				undefined,
				saved,
			);
			expect(created.at(-1)).toMatchObject({
				accountId: "acc_coordinator",
				backend: coordinator,
			});
		}
		// A bot chat that names its backend binds that backend's account.
		const named = bot(direct);
		expect(named?.accountId).toBe("acc_direct");
		expect(named?.backend).toEqual(direct);
	});

	it("R16 B4: a saved non-OMP tab from before accounts (backend and resume handle, no account) binds an account of its backend", () => {
		const direct = { kind: "direct_api" as const, provider: "anthropic" as const };
		const asked: unknown[] = [];
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-r16.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			defaultCoordinatorSelection: () => ({
				accountId: "acc_omp",
				backend: { kind: "omp" as const },
				modelSpec: "",
				subProvider: null,
				env: {},
			}),
			defaultSelectionFor: backend => {
				asked.push(backend);
				return backend.kind === "direct_api"
					? { accountId: "acc_direct", backend, modelSpec: "claude-sonnet-4-6", subProvider: null, env: {} }
					: undefined;
			},
		});
		const resumeHandle = { backend: direct, nativeId: "direct:legacy-1" };
		create(
			"/w/legacy",
			"agent",
			false,
			undefined,
			false,
			undefined,
			"tab-legacy",
			undefined,
			undefined,
			direct,
			resumeHandle,
		);
		const legacy = created.at(-1);
		expect(asked).toContainEqual(direct);
		expect(legacy?.accountId).toBe("acc_direct");
		expect(legacy?.backend).toEqual(direct);
		expect(legacy?.resumeHandle).toEqual(resumeHandle);
		expect(legacy?.model).toBe("claude-sonnet-4-6");
	});

	it("reopens a paired device's closed CLI conversation on the host account that owns its handle, not the default", () => {
		const codex = { kind: "provider_cli" as const, provider: "codex" as const };
		const selection = (accountId: string) => ({
			accountId,
			backend: codex,
			modelSpec: `${accountId}-model`,
			subProvider: null,
			env: {},
		});
		const enabled = new Set(["acc_codex_a", "acc_codex_b"]);
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-owner.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			defaultCoordinatorSelection: () => selection("acc_codex_a"),
			defaultSelectionFor: backend => (backend.kind === "provider_cli" ? selection("acc_codex_a") : undefined),
			resolveAccountSelection: ref => (enabled.has(ref.accountId) ? selection(ref.accountId) : undefined),
		});
		const origin = { deviceId: "peer-1", name: "Laptop", hostName: "Desk" };
		const reopen = (owner: string) => {
			const resumeHandle = { backend: codex, nativeId: "thread_b", metadata: { accountId: owner } };
			// What the host's `tab.open` hands its factory for a device's closed tab (index.ts `createSidecar`).
			create("/w/b", "agent", false, origin, false, undefined, "rtab-b", undefined, undefined, codex, resumeHandle);
			return created.at(-1);
		};
		// Account B owns the thread: its lane runs on B, so Rust's account check accepts the handle.
		expect(reopen("acc_codex_b")).toMatchObject({
			accountId: "acc_codex_b",
			backend: codex,
			model: "acc_codex_b-model",
		});
		// An owner this host has no enabled account for: the tab waits for an explicit pick, never the default's lane.
		const held = reopen("acc_gone");
		expect(held?.deferUntilAccount).toBe(true);
		expect(held?.accountId).toBeUndefined();
		// Its restart asks again: nothing while the owner stays away, the owner itself once it is enabled here.
		expect(held?.resolveHeldAccount?.()).toBeUndefined();
		enabled.add("acc_gone");
		expect(held?.resolveHeldAccount?.()).toMatchObject({ accountId: "acc_gone", backend: codex });
		// A tab that runs is not held: nothing to ask again.
		expect(reopen("acc_codex_b")?.resolveHeldAccount).toBeUndefined();
	});

	it("never resumes a Direct API journal whose owning account is disabled or deleted on another account", () => {
		const direct = { kind: "direct_api" as const, provider: "anthropic" as const };
		const selection = (accountId: string) => ({
			accountId,
			backend: direct,
			modelSpec: `${accountId}-model`,
			subProvider: null,
			env: {},
		});
		const enabled = new Set(["acc_direct_a", "acc_direct_b"]);
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-direct-owner.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			defaultCoordinatorSelection: () => selection("acc_direct_a"),
			defaultSelectionFor: backend => (backend.kind === "direct_api" ? selection("acc_direct_a") : undefined),
			resolveRoleSelection: () => selection("acc_direct_a"),
			resolveAccountSelection: ref => (enabled.has(ref.accountId) ? selection(ref.accountId) : undefined),
		});
		const resumeHandle = {
			backend: direct,
			nativeId: "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13",
			metadata: { accountId: "acc_direct_b" },
		};
		const reopen = (role?: "defaultCoordinator") => {
			// A closed tab reopened from its entry: backend and handle, no saved account.
			create(
				"/w/b",
				"agent",
				false,
				undefined,
				false,
				undefined,
				"tab-b",
				undefined,
				undefined,
				direct,
				resumeHandle,
				role ? { role } : undefined,
			);
			return created.at(-1);
		};
		// B enabled: its own lane resumes its journal.
		expect(reopen()).toMatchObject({ accountId: "acc_direct_b", resumeHandle });
		// B disabled or deleted: no default and no role account takes the journal; the tab waits for a pick with it.
		enabled.delete("acc_direct_b");
		for (const held of [reopen(), reopen("defaultCoordinator")]) {
			expect(held?.deferUntilAccount).toBe(true);
			expect(held?.accountId).toBeUndefined();
			expect(held?.backend).toEqual(direct);
		}
	});

	it("codex R8: normal user tabs use coordinator (never worker from tabId) and paired-device tabs bind a host account or fail closed at 0 accounts", () => {
		const coordinatorSel = {
			accountId: "acc_coord",
			backend: { kind: "direct_api" as const, provider: "anthropic" as const },
			modelId: "claude-opus-4-6",
			subProvider: null,
			provider: "anthropic",
			modelSpec: "claude-opus-4-6",
			env: {},
		};
		const workerSel = {
			accountId: "acc_worker",
			backend: { kind: "direct_api" as const, provider: "open_ai" as const },
			modelId: "gpt-5.4",
			subProvider: null,
			provider: "open_ai",
			modelSpec: "gpt-5.4",
			env: {},
		};
		let hasAccounts = true;
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-r8.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => hasAccounts,
			defaultCoordinatorSelection: () => coordinatorSel,
			resolveRoleSelection: role => (role === "worker" ? workerSel : undefined),
		});

		// P1-3: Normal new tab passed `tabId` as `itemWorkerTab` (like `index.ts:1388`) MUST use coordinator!
		create("/w/normal", "agent", true, undefined, false, undefined, "tab-user-1");
		const normalOpts = created.at(-1);
		expect(normalOpts?.accountId).toBe("acc_coord");
		expect(normalOpts?.orchestrationRole).toBe("defaultCoordinator");

		// Explicit parent or `role: "worker"` DOES use worker account!
		create("/w/child", "agent", true, undefined, false, undefined, "tab-child-1", "parent-session-1");
		const childOpts = created.at(-1);
		expect(childOpts?.accountId).toBe("acc_worker");
		expect(childOpts?.orchestrationRole).toBe("worker");

		// P1-9: Paired-device new tab (`origin` set) binds an enabled registered host account!
		create(
			"/w/remote",
			"agent",
			true,
			{ deviceId: "peer-1", name: "Phone", hostName: "Desk" },
			false,
			undefined,
			"rtab-1",
		);
		const pairedOpts = created.at(-1);
		expect(pairedOpts?.accountId).toBe("acc_coord");
		expect(pairedOpts?.deferUntilAccount).toBeUndefined();

		// P1-9: When host truly has 0 enabled accounts, paired-device new tab also defers fail-closed!
		hasAccounts = false;
		create(
			"/w/remote-zero",
			"agent",
			true,
			{ deviceId: "peer-1", name: "Phone", hostName: "Desk" },
			false,
			undefined,
			"rtab-2",
		);
		const zeroOpts = created.at(-1);
		expect(zeroOpts?.deferUntilAccount).toBe(true);
		expect(zeroOpts?.accountId).toBeUndefined();

		// R16 B4: A v0.1.2 Direct API tab (`backend` and `resumeHandle`, no account) restored while no account is enabled
		// waits for one with its saved backend and journal, so a matching Direct API account resumes that journal.
		const legacyBackend = { kind: "direct_api" as const, provider: "anthropic" as const };
		const legacyHandle = { backend: legacyBackend, nativeId: "direct:legacy-b4" };
		create(
			"/w/legacy-direct",
			"agent",
			false,
			undefined,
			false,
			undefined,
			"tab-legacy-b4",
			undefined,
			undefined,
			legacyBackend,
			legacyHandle,
		);
		const legacyOpts = created.at(-1);
		expect(legacyOpts?.deferUntilAccount).toBe(true);
		expect(legacyOpts?.accountId).toBeUndefined();
		expect(legacyOpts?.backend).toEqual(legacyBackend);
		expect(legacyOpts?.resumeHandle).toEqual(legacyHandle);

		// R9 P1-8: Phone web tab (`web: true`) with an active non-OMP coordinator selection MUST keep
		// its configured non-OMP backend (never collapsing to `undefined` / stock OMP)!
		hasAccounts = true;
		const claudeBackend = { kind: "provider_cli" as const, provider: "claude_code" as const };
		const webCreate = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-kinds-r9-web.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			defaultCoordinatorSelection: () => ({
				accountId: "acc_claude_web",
				backend: claudeBackend,
				modelId: "claude-sonnet-4-6",
				subProvider: null,
				provider: "claude_code",
				modelSpec: "claude-sonnet-4-6",
				env: {},
			}),
		});
		webCreate("/w/phone", "agent", true, undefined, true, undefined, "phone-tab-1");
		const phoneOpts = created.at(-1);
		expect(phoneOpts?.accountId).toBe("acc_claude_web");
		expect(phoneOpts?.backend).toEqual(claudeBackend);
	});

	it("starts a new worker on the backend its spawn checked even after the worker account moved to another", () => {
		const claude = { kind: "provider_cli" as const, provider: "claude_code" as const };
		const omp = { kind: "omp" as const };
		const selection = (backend: IpcAgentBackendId, accountId: string) => ({
			accountId,
			backend,
			modelSpec: "model",
			subProvider: null,
			env: {},
		});
		let worker = selection(claude, "acc_claude");
		let ompAccount: ReturnType<typeof selection> | undefined = selection(omp, "acc_omp");
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-pinned-worker.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			workerSelection: route => ({
				...worker,
				modelSpec: route.slot === 1 ? "design-alternate" : "design-primary",
				effort: "auto",
			}),
			resolveRoleSelection: role => (role === "worker" ? worker : undefined),
			defaultCoordinatorSelection: () => worker,
			defaultSelectionFor: backend => (backend.kind === "omp" ? ompAccount : undefined),
		});
		const spawn = (backend?: IpcAgentBackendId) => {
			create("/w", "agent", true, undefined, false, undefined, "t", "parent", undefined, backend);
			return created.at(-1);
		};
		create("/w", "agent", true, undefined, false, undefined, "t", "parent", undefined, claude, undefined, {
			workerRoute: { role: "design", slot: 1 },
		});
		expect(created.at(-1)).toMatchObject({
			orchestrationRole: "design",
			model: "design-alternate",
			effort: "auto",
			backend: claude,
			accountId: "acc_claude",
		});
		// Checked on claude, still claude: the worker account.
		expect(spawn(claude)).toMatchObject({ accountId: "acc_claude", backend: claude });
		// Checked on omp while the worker account is claude: an omp account, never claude.
		expect(spawn(omp)).toMatchObject({ accountId: "acc_omp", backend: omp });
		// No account of the checked backend any more: it waits for one, still on it.
		ompAccount = undefined;
		const waiting = spawn(omp);
		expect(waiting?.deferUntilAccount).toBe(true);
		expect(waiting?.backend).toEqual(omp);
		// Unpinned, it follows the worker account as before.
		worker = selection(omp, "acc_worker_omp");
		expect(spawn()).toMatchObject({ accountId: "acc_worker_omp", backend: omp });

		// A paired owner's managed worker opened here (an origin, its item tab, no parent) checked on omp while this
		// computer's default moved to claude after its accept: it still starts on omp.
		ompAccount = selection(omp, "acc_omp");
		worker = selection(claude, "acc_claude");
		const origin = { deviceId: "owner", name: "Owner", hostName: "Host" };
		const peerOpen = (backend?: IpcAgentBackendId) => {
			create("/w", "agent", true, origin, false, undefined, "item-abc", undefined, undefined, backend);
			return created.at(-1);
		};
		expect(peerOpen(omp)).toMatchObject({ accountId: "acc_omp", backend: omp });
		expect(peerOpen(claude)).toMatchObject({ accountId: "acc_claude", backend: claude });
		// Nothing pinned: the default coordinator's, as every tab a paired computer opens here.
		expect(peerOpen()).toMatchObject({ accountId: "acc_claude", backend: claude });
	});

	it("spawns a worker pinned to its pre-flight backend on the pool's model of it, not the account's first cached one", () => {
		const claude = { kind: "provider_cli" as const, provider: "claude_code" as const };
		const codex = { kind: "provider_cli" as const, provider: "codex" as const };
		const pick = (backend: IpcAgentBackendId, accountId: string, modelId: string) => ({
			accountId,
			backend,
			modelId,
			modelSpec: modelId,
			subProvider: null,
			env: {},
		});
		// The worker pool names only claude-opus-5-5 and gpt-6.2-astra; the codex account's first cached model is
		// gpt-6.2-sol. Since the pre-flight picked codex, the unpinned pick moved to claude (its memory expired).
		const pool = [pick(claude, "acc_claude", "claude-opus-5-5"), pick(codex, "acc_codex", "gpt-6.2-astra")];
		const fromPool = (pinned?: IpcAgentBackendId) =>
			pinned ? pool.find(entry => ipcBackendsEqual(entry.backend, pinned)) : pool[0];
		const create = localSidecarFactory({
			bridgeDir: "/bridge",
			builtinDir: "/builtin",
			proxyEnv: async () => ({}),
			bridgeHealth: new BridgeHealth(() => {}),
			sessionKinds: new SessionKindStore(path.join(os.tmpdir(), "momo-factory-pinned-pool.json")),
			replyLanguagePref: () => undefined,
			userProfilePref: () => undefined,
			nextPromptPrefs: () => ({ suggestions: true, inline: true }),
			autoTitlePrefs: () => ({ enabled: true, evolve: true, suppressed: false }),
			judgeAssistPref: () => true,
			delegationPref: () => undefined,
			accountRotationPref: () => undefined,
			accountRotationLedger: "/ledger.json",
			launchFlags: () => [],
			hasRegisteredAccounts: () => true,
			workerSelection: (_route, pinned) => fromPool(pinned),
			resolveRoleSelection: (role, pinned) => (role === "worker" ? fromPool(pinned) : undefined),
			defaultCoordinatorSelection: () => pool[0],
			defaultSelectionFor: backend =>
				backend.kind === "provider_cli" && backend.provider === "codex"
					? pick(codex, "acc_codex", "gpt-6.2-sol")
					: undefined,
		});
		create("/w", "agent", true, undefined, false, undefined, "t", "parent", undefined, codex, undefined, {
			workerRoute: { role: "worker", slot: 0 },
		});
		expect(created.at(-1)).toMatchObject({ accountId: "acc_codex", backend: codex, model: "gpt-6.2-astra" });
		// A pinned worker with no route of its own: the worker role's model of that backend too.
		create("/w", "agent", true, undefined, false, undefined, "t", "parent", undefined, codex);
		expect(created.at(-1)).toMatchObject({ accountId: "acc_codex", backend: codex, model: "gpt-6.2-astra" });
	});
});

describe("freshWorkerBackend", () => {
	const selection = (backend: IpcAgentBackendId) => ({
		accountId: `acc_${backend.kind}`,
		backend,
		modelSpec: "model",
		subProvider: null,
		env: {},
	});
	const claude = { kind: "provider_cli" as const, provider: "claude_code" as const };
	const none = () => undefined;

	it("names the worker role's backend first, else the default coordinator's", () => {
		expect(
			freshWorkerBackend({
				hasRegisteredAccounts: () => true,
				resolveRoleSelection: role => (role === "worker" ? selection(claude) : undefined),
				defaultCoordinatorSelection: () => selection({ kind: "omp" }),
				detectedDefaultBackend: none,
			}),
		).toEqual(claude);
		expect(
			freshWorkerBackend({
				hasRegisteredAccounts: () => true,
				resolveRoleSelection: none,
				defaultCoordinatorSelection: () => selection(claude),
				detectedDefaultBackend: none,
			}),
		).toEqual(claude);
	});

	it("knows none while no account is enabled, and is stock omp without accounts or defaults", () => {
		expect(
			freshWorkerBackend({ hasRegisteredAccounts: () => false, detectedDefaultBackend: () => claude }),
		).toBeUndefined();
		expect(freshWorkerBackend({ detectedDefaultBackend: none })).toEqual({ kind: "omp" });
		expect(freshWorkerBackend({ defaultBackend: () => claude, detectedDefaultBackend: none })).toEqual(claude);
	});
});

describe("freshPeerTabBackend", () => {
	const claude = { kind: "provider_cli" as const, provider: "claude_code" as const };
	const selection = (backend: IpcAgentBackendId) => ({
		accountId: `acc_${backend.kind}`,
		backend,
		modelSpec: "model",
		subProvider: null,
		env: {},
	});

	it("names the default coordinator's backend a paired computer's tab starts on, else stock omp", () => {
		expect(
			freshPeerTabBackend({
				hasRegisteredAccounts: () => true,
				defaultCoordinatorSelection: () => selection(claude),
			}),
		).toEqual(claude);
		expect(freshPeerTabBackend({})).toEqual({ kind: "omp" });
	});

	it("knows none while no account is enabled or none is chosen, so the owner's check refuses the worker", () => {
		expect(
			freshPeerTabBackend({
				hasRegisteredAccounts: () => false,
				defaultCoordinatorSelection: () => selection(claude),
			}),
		).toBeUndefined();
		expect(
			freshPeerTabBackend({ hasRegisteredAccounts: () => true, defaultCoordinatorSelection: () => undefined }),
		).toBe(undefined);
	});
});
