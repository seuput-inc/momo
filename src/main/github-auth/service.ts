/**
 * Transport for the GitHub connection card owned by momo-core (`gh/auth/service.rs`). The core finds gh and git, runs
 * them, installs gh and pushes `github-auth:state` itself; main's port only opens, reads, presses Enter in and ends the
 * sign-in's terminal in the stock helper, which main starts and owns.
 */
import { EMPTY_GITHUB_AUTH_STATE, type GithubAuthState, type GithubStarState } from "../../shared/github-auth";
import { PRODUCT_REPO } from "../../shared/product-repo";
import type { SetupItemState } from "../../shared/setup";
import { CorePort } from "../core/ports";
import { CORE_EXITED, core } from "../core/process";
import type { CoreRunner } from "../local/git/exec";
import type { PtyHandle, PtyLauncher } from "./pty";

/**
 * The tests' fake gh and git (`service.test.ts`). Production passes none: the core finds gh and git, builds their
 * runners and the sign-in's environment, installs gh through setup's gh item and pushes the card's state to every
 * desktop window itself (`gh/auth/natives.rs`).
 */
export interface GithubAuthFakes {
	/** Absolute gh path, or null when not installed. */
	resolveGh(): Promise<string | null>;
	/** Absolute git path, or null when no usable git exists. */
	resolveGit(): Promise<string | null>;
	/**
	 * gh is missing at a sign-in: install it now and resolve with setup's gh item once the attempt ended. Absent: a
	 * missing gh simply fails the sign-in.
	 */
	installGh?(): Promise<SetupItemState>;
	/** The user cancelled the sign-in while gh installed for it: stop that install. */
	cancelGhInstall?(): void;
	/** How gh (or, for git's identity, git) at `bin` runs in the core. */
	runner(bin: string): Promise<CoreRunner>;
	/** The whole environment `gh auth login` runs with. */
	loginEnv(): Promise<Record<string, string>>;
	/** The login's working directory. */
	home: string;
}

export interface GithubAuthDeps extends Partial<GithubAuthFakes> {
	/** The sign-in's terminal (`gh auth login` refuses to run without a TTY): the stock helper's in production. */
	pty: PtyLauncher;
	/** The card's state: the empty one when the core ended (production), and every change with fakes. */
	onState(state: GithubAuthState): void;
	/** gh's device code expires; the flow ends on its own after this. */
	loginTimeoutMs?: number;
}

/** The fakes, when the deps carry them all. */
function fakesOf(deps: GithubAuthDeps): GithubAuthFakes | null {
	const { resolveGh, resolveGit, runner, loginEnv, home } = deps;
	if (!resolveGh || !resolveGit || !runner || !loginEnv || home === undefined) return null;
	return { ...deps, resolveGh, resolveGit, runner, loginEnv, home };
}

export class GithubAuthService {
	readonly #port: CorePort;
	readonly #deps: GithubAuthDeps;
	readonly #fakes: GithubAuthFakes | null;
	readonly #terminals = new Map<number, PtyHandle>();
	readonly #offExit: () => void;
	#offReady?: () => void;
	#nextTerminal = 0;
	#state = EMPTY_GITHUB_AUTH_STATE;
	#disposed = false;
	#epoch = 0;

	constructor(deps: GithubAuthDeps) {
		this.#deps = deps;
		const fakes = fakesOf(deps);
		this.#fakes = fakes;
		// The sign-in's terminal is the stock helper's, which main starts and owns (`stockPtyLauncher`); everything
		// else the card needs is the core's own unless the tests' fakes answer it.
		const terminal = {
			spawn: async ({
				gh,
				args,
				env,
				cwd,
			}: {
				gh: string;
				args: string[];
				env?: Record<string, string>;
				cwd?: string;
			}) => {
				const epoch = this.#epoch;
				const pty = await deps.pty({
					application: gh,
					args,
					cwd: cwd ?? fakes?.home ?? "",
					env: env ?? (await fakes?.loginEnv()) ?? {},
				});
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
		};
		this.#port = new CorePort(
			fakes
				? {
						...terminal,
						tools: async ({ git }: { git: boolean }) => {
							const bins = await Promise.all([fakes.resolveGh(), git ? fakes.resolveGit() : null]);
							const [gh, gitRunner] = await Promise.all(bins.map(bin => (bin ? fakes.runner(bin) : null)));
							return { gh, git: gitRunner, cwd: fakes.home };
						},
						resolveGh: () => fakes.resolveGh(),
						installGh: async () => (await fakes.installGh?.())?.phase,
						cancelGhInstall: () => fakes.cancelGhInstall?.(),
						changed: (state: GithubAuthState) => {
							this.#state = state;
							deps.onState(state);
						},
					}
				: terminal,
		);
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
			// Production installs through setup's gh item in the core.
			install: this.#fakes ? !!this.#fakes.installGh : true,
			loginTimeoutMs: this.#deps.loginTimeoutMs,
			mainTools: !!this.#fakes,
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
