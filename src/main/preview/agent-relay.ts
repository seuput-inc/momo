/**
 * The preview's side of stock omp's browser relay (`tools/browser/relay/`): the preview WebContentsView plays stock's
 * companion Chrome extension, with Electron's `webContents.debugger` (the shell's `wc.cdp.send` target) in place of
 * `chrome.debugger`. The browser-level CDP facade stays stock's (RelayBridge).
 *
 * The core's `previewRelay` hub kind (`crates/services/src/browsing/relay.rs`) speaks the extension wire protocol,
 * decides which commands and sessions the agent may reach and words every frame posted back; this file only carries
 * those decisions out on the page's debugger. The core tracks announced sessions at its socket for local attachments.
 * Main holds the paired attachment's checkpoint and forwards its frames over the link.
 */
import { randomUUID } from "node:crypto";
import type { Debugger } from "electron";
import { hub, sharedInstance } from "../core/hub";

const instance = sharedInstance("previewRelay");

function ask<T>(method: string, params: unknown): T {
	return hub().callOnce<T>(instance, method, params);
}

/** The slice of Electron's per-page debugger the relay drives. */
export type RelayDebugger = Pick<Debugger, "attach" | "detach" | "isAttached" | "sendCommand" | "on" | "off"> & {
	attachRelay?(binding?: string): void;
	onRelayFrame?(post: (frame: object) => void): () => void;
};

/** The preview page as the relay sees it. */
interface RelayPage {
	/** Stable numeric tab id (the preview webContents id). */
	readonly id: number;
	url(): string;
	title(): string;
	userAgent(): string;
	readonly debugger: RelayDebugger;
	/** Give a never-loaded page a renderer (about:blank): page-domain commands wait forever without one. */
	ensureRenderer(): Promise<void>;
}

/** What the core makes of one relay frame: a frame to post, or a step for the page's debugger. */
type RpcStep =
	| { post: object }
	| { id: number; run: "attach" }
	| { id: number; run: "detach" }
	| {
			id: number;
			run: "send";
			method: string;
			params?: Record<string, unknown>;
			sessionId?: string;
			history?: true;
	  };

/** The announced sessions after a debugger event, and the frame to post for it (null: none). */
interface EventStep {
	sessions: string[];
	post: object | null;
}

/**
 * What the agent just did: the CDP method it sent with its params and session ("" = it let go of the debugger, "attach"
 * = it took it). A returned promise holds the command until it settles.
 */
type RelayActivity = (method: string, params?: unknown, sessionId?: string) => void | Promise<void>;

/** Plays stock's relay extension for one preview page over an established socket. */
export class PreviewRelayExtension {
	readonly #page: RelayPage;
	readonly #post: (message: object) => void;
	readonly #onActivity: RelayActivity;
	readonly #blockLoopback: boolean;
	readonly #persistentProfile: boolean;
	readonly #localSocket?: number;
	#binding?: string;
	readonly #stopFrames?: () => void;
	#relayDetaching = false;
	#disposed = false;
	/** Sessions this page's own debugger announced (its frames and workers), as the core last returned them. */
	#sessions: string[] = [];

	readonly #onMessage = (_event: unknown, method: string, params: unknown, sessionId?: string) => {
		let step: EventStep;
		try {
			step = ask("event", {
				tab: this.#page.id,
				method,
				params,
				sessionId,
				sessions: this.#sessions,
				persistentProfile: this.#persistentProfile,
			});
		} catch {
			return;
		}
		this.#sessions = step.sessions;
		if (step.post) this.#post(step.post);
	};

	readonly #onDetach = (_event: unknown, reason: string) => {
		const relayInitiated = this.#relayDetaching;
		this.#relayDetaching = false;
		this.#sessions = [];
		this.#unbind();
		try {
			this.#post(ask<EventStep>("detached", { tab: this.#page.id, reason, relayInitiated }).post!);
		} catch {
			// The relay hears the detach when its next command fails.
		}
		this.#onActivity("");
	};

	/**
	 * `blockLoopback`: the agent is a paired host's, so this computer's own addresses (localhost) are not its to open
	 * (the Preview's rule for a host's tab; a page's own navigations are held to it by `will-frame-navigate`).
	 * `persistentProfile`: the page keeps a persistent profile's sign-ins, whose cookies no CDP method reads or changes.
	 */
	constructor(
		page: RelayPage,
		post: (message: object) => void,
		onActivity: RelayActivity,
		options: { blockLoopback?: boolean; persistentProfile?: boolean; localSocket?: number } = {},
	) {
		this.#page = page;
		this.#post = post;
		this.#onActivity = onActivity;
		this.#blockLoopback = options.blockLoopback === true;
		this.#persistentProfile = options.persistentProfile === true;
		this.#localSocket = options.localSocket;
		this.#stopFrames = page.debugger.onRelayFrame?.(post);
		page.debugger.on("message", this.#onMessage);
		page.debugger.on("detach", this.#onDetach);
	}

	/** True while the agent holds the page's debugger. */
	get attached(): boolean {
		return !this.#disposed && this.#page.debugger.isAttached();
	}

	#facts() {
		return {
			id: this.#page.id,
			url: this.#page.url(),
			title: this.#page.title(),
			userAgent: this.#page.userAgent(),
		};
	}

	/** The extension's first message: our single tab, and whether a debugger is already ours. */
	hello(instanceId: string): object {
		return ask("hello", { instanceId, page: this.#facts(), attached: this.attached });
	}

	/** The page navigated or retitled. */
	pageUpdated(): void {
		try {
			this.#post(ask("tabUpdated", this.#facts()));
		} catch {
			// The next update or hello carries the page again.
		}
	}

	/** One relay → extension frame; `pong` and anything unknown are no RPC. */
	handle(raw: string): void {
		let step: RpcStep | null;
		try {
			step = ask("rpc", {
				frame: raw,
				tab: this.#page.id,
				sessions: this.#sessions,
				binding: this.#binding,
				blockLoopback: this.#blockLoopback,
				persistentProfile: this.#persistentProfile,
				disposed: this.#disposed,
			});
		} catch {
			return;
		}
		if (!step) return;
		if ("post" in step) {
			this.#post(step.post);
			return;
		}
		const { id } = step;
		this.#run(step).then(
			result => this.#answer({ id, result }),
			(error: unknown) => this.#answer({ id, error: error instanceof Error ? error.message : String(error) }),
		);
	}

	#answer(answer: { id: number; result?: unknown; error?: string }): void {
		try {
			this.#post(ask("answer", answer));
		} catch {
			// The relay's own deadline answers the command.
		}
	}

	async #run(step: Exclude<RpcStep, { post: object }>): Promise<unknown> {
		const debuggerApi = this.#page.debugger;
		if (step.run === "attach") {
			await this.#page.ensureRenderer();
			if (this.#disposed) throw new Error("The preview stopped sharing this page");
			if (!debuggerApi.isAttached()) {
				if (debuggerApi.attachRelay) {
					if (this.#localSocket !== undefined) {
						const binding = randomUUID();
						ask("bind", {
							tab: this.#page.id,
							socket: this.#localSocket,
							binding,
							persistentProfile: this.#persistentProfile,
						});
						this.#binding = binding;
					}
					try {
						debuggerApi.attachRelay(this.#binding);
					} catch (error) {
						this.#unbind();
						throw error;
					}
				} else debuggerApi.attach("1.3");
			}
			this.#onActivity("attach");
			return {};
		}
		if (step.run === "detach") {
			if (debuggerApi.isAttached()) {
				this.#relayDetaching = true;
				debuggerApi.detach();
			}
			return {};
		}
		const { method, params, sessionId } = step;
		if (step.history) {
			const history: unknown = await debuggerApi.sendCommand("Page.getNavigationHistory", undefined, sessionId);
			const refused = ask<string | null>("history", { history, params, blockLoopback: this.#blockLoopback });
			if (refused) throw new Error(refused);
		}
		// Awaited: a screenshot waits until the agent's pointer drawn on the page is out of the picture.
		await this.#onActivity(method, params, sessionId);
		return debuggerApi.sendCommand(method, params, sessionId);
	}

	#unbind(): void {
		const binding = this.#binding;
		if (binding === undefined) return;
		this.#binding = undefined;
		try {
			ask("unbind", { tab: this.#page.id, binding });
		} catch {
			// A lost core dropped both the binding and the socket.
		}
	}

	/** Release the debugger and stop forwarding (take over, stop, or the relay went away). */
	dispose(): void {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#unbind();
		const debuggerApi = this.#page.debugger;
		this.#stopFrames?.();
		debuggerApi.off("message", this.#onMessage);
		debuggerApi.off("detach", this.#onDetach);
		if (debuggerApi.isAttached()) {
			try {
				debuggerApi.detach();
			} catch {
				// Already detached by the page going away.
			}
		}
	}
}

/**
 * The relay endpoint the bridge returned, accepted only as stock's loopback relay (`http://127.0.0.1:<port>`) with a
 * token (the core decides); anything else, or no answer, is refused so the preview never dials elsewhere.
 */
export function relayExtensionUrl(url: string, token: string): string | null {
	try {
		return ask<string | null>("endpoint", { url, token });
	} catch {
		return null;
	}
}
