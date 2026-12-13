/** The setup and omp update checks exercise the native tools queue through the hub. */
import type { McpLiveChange } from "../../../resources/gui-bridge/extensions/mcp-contracts";
import type { CliUpdateState } from "../../../src/shared/cli-update";
import type { ExtensionUpdateState } from "../../../src/shared/extension-update";
import type { RuntimeErrorSource } from "../../../src/shared/ipc-types";
import type { OmpUpdateState } from "../../../src/shared/omp-update";
import type { SetupPlatform, SetupState } from "../../../src/shared/setup";
import { type HubItem, hub } from "../core/hub";
import { core, isHubGivenUp } from "../core/process";
import type { OmpResolution } from "../omp-runtime";
import { writeRuntimeLog } from "../runtime-log";

interface ExtensionApplyPlan {
	/** Skills, commands or plugin files changed: run the `/reload-plugins` reload. */
	reload: boolean;
	/** A plugin that binds at session creation changed: restart the tab (implies the reload). */
	restart: boolean;
	/** MCP servers whose package or binary changed: reconnect them. */
	reconnect: string[];
	/**
	 * MCP configuration or credentials another session changed (the core's pool/mcp_live.rs): the bridge's `mcp_sync` brings the
	 * tab's connections to what disk says, touching only what moved.
	 */
	mcp?: McpLiveChange;
}

interface ToolsOpts {
	platform: SetupPlatform;
	arch: string;
	toolsDir: string;
	userData: string;
	appVersion: string;
	/** `TESTED_OMP_VERSION`: the omp this release was tested with. */
	testedOmp: string;
	/** Setup installs on its own (a packaged app outside headless, or a test installer). */
	automatic: boolean;
	/** Which updaters check on a timer in this launch. */
	scheduled: { omp: boolean; cli: boolean; ext: boolean };
	testInstaller?: string | null;
	testDownload?: { url: string; sha256: string } | null;
	/** The verified list's file a test launch reads instead of the network (`MOMO_TEST_OMP_COMPAT`, unpacked only). */
	testOmpCompat?: string | null;
	/** The core's timers are main's (a test's fake timers drive them). */
	manual?: boolean;
	/** Setup's: `%SystemRoot%`, the agent-desktop the app ships, Bun's root (`BUN_INSTALL` or `~/.bun`). */
	systemRoot?: string;
	agentDesktopBundle?: string | null;
	/** Momo's bundled `momo-builtin` root (`resources/momo-builtin`): canonical built-in default skill packs. */
	builtinDir?: string | null;
	bunInstall: string;
	/** A test's server on 127.0.0.1 standing in for every host setup's lookups and downloads reach. */
	mirror?: string | null;
	/** `new Intl.Collator().resolvedOptions().locale`: extension rows sort by name as `localeCompare` sorts here. */
	locale?: string;
	/**
	 * `process.cwd()` and, on Windows, the `=X:` per-drive directories of `process.env`: a relative PATH entry or
	 * launcher resolves against main's directories, as `findOnPath`/`execFile`/`readInstall` did here, not the core's.
	 */
	cwd?: string;
	driveCwds?: Record<string, string>;
}

interface ToolsState {
	setup: SetupState;
	omp: OmpUpdateState;
	cli: CliUpdateState;
	ext: ExtensionUpdateState;
}

type ToolsPart = keyof ToolsState;

/** What the instance tells main. */
type ToolsItem =
	| { k: "state"; part: ToolsPart; state: ToolsState[ToolsPart] }
	| { k: "log"; source: RuntimeErrorSource; message: string; details: Record<string, unknown> }
	| { k: "stalled"; chain: string; label: string; ms: number }
	| { k: "timer"; timer: number; ms: number }
	| { k: "clearTimer"; timer: number }
	/** The omp updater installed `version`: main's one "omp updated" toast. */
	| { k: "ompUpdated"; version: string };

/** What the core asks main, until the owners of these move into the core; each may answer with a promise. */
interface ToolsAsks {
	/**
	 * Setup's detection of omp: main's resolution (`systemOmp()`), resolved again (`refreshSystemOmp()`) when `fresh`
	 * (every detection after the launch's first, which follows an install or an update).
	 */
	ompResolution(fresh: boolean): Promise<OmpResolution | { ok: true; runtime: { bin: string } }>;
	/** omp became usable: restart the tabs that waited, the stats server. */
	ompReady(): void | Promise<void>;
	/** Settles once the first tab is ready or its grace passed (setup's optional installs wait for it). */
	firstTab(): Promise<void>;
	/** Before omp is replaced: stop the stats server and the stock helper. */
	releaseHelpers(): Promise<void>;
	/** After an omp install (`updated`: a new omp runs): start them again, restart the tabs on it. */
	resume(updated: boolean): Promise<void>;
	/** An extension pass's plan for main's own and its hosted tabs. */
	applyExtensionUpdate(plan: ExtensionApplyPlan): void | Promise<void>;
	/** An OS notification; its text from main's table. */
	notify(kind: string, params: Record<string, unknown>): void | Promise<void>;
	/** A stock worker request. */
	stock(method: string, params: unknown, timeoutMs: number): Promise<unknown>;
	/** The working folders of this computer's open local and hosted tabs (project-scoped plugins and skills). */
	workspaceDirs(): string[] | Promise<string[]>;
}

interface ToolsClientDeps {
	opts: ToolsOpts;
	asks: ToolsAsks;
	/** A part changed: send it to the windows and paired devices. */
	onState(part: ToolsPart, state: ToolsState[ToolsPart]): void;
	/** The omp updater installed a new omp (the focused window's toast). */
	onOmpUpdated?(version: string): void;
}

function answer(asks: ToolsAsks, q: string, item: HubItem): unknown {
	switch (q) {
		case "ompResolution":
			return asks.ompResolution(item.fresh === true);
		case "ompReady":
			return asks.ompReady();
		case "firstTab":
			return asks.firstTab();
		case "releaseHelpers":
			return asks.releaseHelpers();
		case "resume":
			return asks.resume(item.updated === true);
		case "applyExtensionUpdate":
			return asks.applyExtensionUpdate(item.plan as ExtensionApplyPlan);
		case "notify":
			return asks.notify(String(item.kind), (item.params ?? {}) as Record<string, unknown>);
		case "stock":
			return asks.stock(String(item.method), item.params, Number(item.timeoutMs));
		case "workspaceDirs":
			return asks.workspaceDirs();
		default:
			throw new Error(`the tools hub asked what main does not answer: ${q}`);
	}
}

export class ToolsClient {
	readonly #deps: ToolsClientDeps;
	#id: number | null = null;
	/** `start` was called: an instance opened again on a new core starts again (setup detects, the timers run). */
	#started = false;
	/** Re-opens the hub instance when a restarted core comes up so direct core IPC always finds it live. */
	#offReady: (() => void) | null = null;
	/** The core's timers main runs, by the core's id (a `manual` instance). */
	readonly #timers = new Map<number, NodeJS.Timeout>();

	constructor(deps: ToolsClientDeps) {
		this.#deps = deps;
	}

	/** The open instance; opened again on a new core after the hub was lost. */
	#instance(): number {
		if (this.#id !== null) return this.#id;
		const id = hub().nextId();
		hub().open(
			id,
			"tools",
			{ ...this.#deps.opts, now: Date.now() },
			{
				item: item => this.#item(id, item as ToolsItem),
				ask: (q, item) => answer(this.#deps.asks, q, item),
				lost: () => {
					if (this.#id !== id) return;
					this.#id = null;
					this.#clearTimers();
				},
			},
		);
		this.#id = id;
		if (this.#started) hub().call(id, "start");
		return id;
	}

	#item(id: number, item: ToolsItem): void {
		switch (item.k) {
			case "state":
				this.#deps.onState(item.part, item.state);
				return;
			case "log":
				writeRuntimeLog({ source: item.source, message: item.message, details: item.details });
				return;
			case "stalled":
				try {
					writeRuntimeLog({
						source: "chain-stall",
						message: `${item.chain}: ${item.label} stopped after ${item.ms} ms`,
						details: { level: "warn", chain: item.chain, step: item.label, ms: item.ms },
					});
				} catch {
					// A log failure must not interrupt processing of the remaining items.
				}
				return;
			case "timer":
				clearTimeout(this.#timers.get(item.timer));
				this.#timers.set(
					item.timer,
					setTimeout(() => {
						this.#timers.delete(item.timer);
						try {
							if (this.#id === id) hub().call(id, "fire", { timer: item.timer, now: Date.now() });
						} catch (error) {
							// Given up: the fire went out in order, and the live core runs it.
							if (!isHubGivenUp(error)) throw error;
						}
					}, item.ms),
				);
				return;
			case "clearTimer":
				clearTimeout(this.#timers.get(item.timer));
				this.#timers.delete(item.timer);
				return;
			case "ompUpdated":
				this.#deps.onOmpUpdated?.(item.version);
				return;
		}
	}

	#clearTimers(): void {
		for (const timer of this.#timers.values()) clearTimeout(timer);
		this.#timers.clear();
	}

	state(): ToolsState {
		return hub().call<ToolsState>(this.#instance(), "state");
	}

	/** The launch: setup's first pass, then each scheduled updater ticks and goes on on its timer. */
	start(): boolean {
		const id = this.#instance();
		this.#started = true;
		this.#offReady ??= core().on("ready", () => {
			if (!this.#started || this.#id !== null || core().shuttingDown) return;
			try {
				this.#instance();
			} catch {}
		});
		return hub().call<boolean>(id, "start");
	}

	/** The quit: the running step and what it started end, nothing queued runs. */
	close(): void {
		this.#offReady?.();
		this.#offReady = null;
		this.#started = false;
		const id = this.#id;
		this.#id = null;
		if (id === null) return;
		try {
			hub().call(id, "close");
		} finally {
			this.#clearTimers();
			hub().close(id);
		}
	}

	setupRetry(item: unknown): Promise<unknown> {
		return hub().callLater(this.#instance(), "setup.retry", { item });
	}

	/** Update now for omp: joins a pass that runs or waits. */
	ompNow(): Promise<unknown> {
		return hub().callLater(this.#instance(), "omp.now");
	}
}
