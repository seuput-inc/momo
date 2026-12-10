/** Transport for the GitHub connection card owned by momo-core (gh/auth/service.rs). */
import { EMPTY_GITHUB_AUTH_STATE, type GithubAuthState, type GithubStarState } from "../../shared/github-auth";
import { PRODUCT_REPO } from "../../shared/product-repo";
import type { SetupItemState } from "../../shared/setup";
import { CorePort } from "../core/ports";
import { CORE_EXITED, core } from "../core/process";
import type { CoreRunner } from "../local/git/exec";
import type { PtyHandle, PtyLauncher } from "./pty";

export interface GithubAuthDeps {
	/** Absolute gh path, or null when not installed. */
	resolveGh(): Promise<string | null>;
	/** Absolute git path, or null when no usable git exists. */
	resolveGit(): Promise<string | null>;
	/**
	 * gh is missing at a sign-in: machine setup's gh item installs it now (no back-off: the user asked) and
	 * resolves with that item's state once the attempt ended. Absent: a missing gh simply fails the sign-in.
	 */
	installGh?(): Promise<SetupItemState>;
	/** The user cancelled the sign-in while gh installed for it: stop that install. */
	cancelGhInstall?(): void;
	/** How gh (or, for git's identity, git) at `bin` runs in the core: `ghRunner` in production. */
	runner(bin: string): Promise<CoreRunner>;
	pty: PtyLauncher;
	/** The whole environment `gh auth login` runs with. */
	loginEnv(): Promise<Record<string, string>>;
	/** The login's working directory. */
	home: string;
	onState(state: GithubAuthState): void;
	/** gh's device code expires; the flow ends on its own after this. */
	loginTimeoutMs?: number;
}

export class GithubAuthService {
	readonly #port: CorePort;
	readonly #deps: GithubAuthDeps;
	readonly #terminals = new Map<number, PtyHandle>();
	readonly #offExit: () => void;
	#offReady?: () => void;
	#nextTerminal = 0;
	#state = EMPTY_GITHUB_AUTH_STATE;
	#disposed = false;
	#epoch = 0;

	constructor(deps: GithubAuthDeps) {
		this.#deps = deps;
		this.#port = new CorePort({
			tools: async ({ git }: { git: boolean }) => {
				const bins = await Promise.all([deps.resolveGh(), git ? deps.resolveGit() : null]);
				const [gh, gitRunner] = await Promise.all(bins.map(bin => (bin ? deps.runner(bin) : null)));
				return { gh, git: gitRunner, cwd: deps.home };
			},
			resolveGh: () => deps.resolveGh(),
			installGh: async () => (await deps.installGh?.())?.phase,
			cancelGhInstall: () => deps.cancelGhInstall?.(),
			changed: (state: GithubAuthState) => {
				this.#state = state;
				deps.onState(state);
			},
			spawn: async ({ gh, args }: { gh: string; args: string[] }) => {
				const epoch = this.#epoch;
				const pty = await deps.pty({ application: gh, args, cwd: deps.home, env: await deps.loginEnv() });
				if (this.#disposed || epoch !== this.#epoch) {
					pty.kill();
					throw new Error("GitHub sign-in service closed");
				}
				const id = ++this.#nextTerminal;
				this.#terminals.set(id, pty);
				return id;
			},
			read: async (id: number) => {
				const pty = this.#terminals.get(id);
				if (!pty) return { data: "", exited: true };
				const chunk = await pty.read();
				if (chunk.exited) this.#terminals.delete(id);
				return chunk;
			},
			enter: (id: number) => this.#terminals.get(id)?.write("\r"),
			kill: (id: number) => {
				this.#terminals.get(id)?.kill();
				this.#terminals.delete(id);
			},
		});
		this.#offExit = core().on(CORE_EXITED, () => {
			this.#releaseTerminals();
			this.#state = EMPTY_GITHUB_AUTH_STATE;
			deps.onState(this.#state);
		});
	}

	state(): GithubAuthState {
		return this.#state;
	}

	#config() {
		return {
			port: this.#port.id,
			repo: PRODUCT_REPO,
			install: !!this.#deps.installGh,
			loginTimeoutMs: this.#deps.loginTimeoutMs,
		};
	}

	bindIpc(): void {
		const bind = () => {
			void core()
				.call("gh.authPort", this.#config())
				.catch(() => {});
		};
		this.#offReady ??= core().on("ready", bind);
		bind();
	}

	async #call<T = GithubAuthState>(method: string, args: object = {}): Promise<T> {
		const { result } = await core().call<T>(
			"gh.authService",
			{ ...this.#config(), method, args },
			{ timeoutMs: Infinity },
		);
		return result;
	}

	refresh(force = false) {
		return this.#call("refresh", { force });
	}
	startLogin(scopes?: "project") {
		return this.#call("startLogin", { scopes });
	}
	openLogin() {
		return this.#call("openLogin");
	}
	cancelLogin() {
		return this.#call("cancelLogin");
	}
	logout() {
		return this.#call("logout");
	}
	switchAccount(login: unknown) {
		return this.#call("switchAccount", { login });
	}
	fillIdentity() {
		return this.#call("fillIdentity");
	}
	productStar(star: boolean) {
		return this.#call<GithubStarState>("productStar", { star });
	}

	#releaseTerminals() {
		this.#epoch++;
		for (const pty of this.#terminals.values()) pty.kill();
		this.#terminals.clear();
	}

	async dispose(): Promise<void> {
		if (this.#disposed) return;
		this.#disposed = true;
		this.#offReady?.();
		try {
			if (core().generation) await this.cancelLogin();
		} finally {
			this.#offExit();
			this.#releaseTerminals();
			this.#port.close();
		}
	}
}
