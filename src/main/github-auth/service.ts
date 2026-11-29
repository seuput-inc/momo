/**
 * In-app GitHub sign-in: `gh auth login --web` in a PTY (gh insists on a TTY),
 * its device code handed to the renderer, gh's "Press Enter to open" pause held
 * until the user asked for the GitHub page (so a browser never covers a code
 * nobody has seen), then the commit identity filled from the account where git
 * has none. One sign-in at a time; a new start ends the old one. Re-derived
 * from mixdog's github-cli.ts (Apache-2.0) facts, not its code.
 */

import {
	EMPTY_GITHUB_AUTH_STATE,
	type GithubAuthAction,
	type GithubAuthState,
	type GithubLoginFailure,
	type GithubStarState,
	githubLoginLive,
} from "../../shared/github-auth";
import { PRODUCT_REPO } from "../../shared/product-repo";
import type { SetupItemState } from "../../shared/setup";
import type { CoreRunner } from "../local/git/exec";
import { type AuthTools, authCheck, authFillIdentity, authLogout, authSwitch, repoStar } from "./cli";
import type { PtyChunk, PtyHandle, PtyLauncher } from "./pty";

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

export const LOGIN_ARGS = ["auth", "login", "--hostname", "github.com", "--git-protocol", "https", "--web"];
export const PROJECT_SCOPE_ARGS = ["auth", "refresh", "--hostname", "github.com", "--scopes", "read:project,project"];
const DEFAULT_DEVICE_URL = "https://github.com/login/device";
const LOGIN_TIMEOUT_MS = 10 * 60_000;
const OUTPUT_LIMIT = 20_000;
/** A completed status check is reused this long unless a caller forces a new one. */
const CHECK_TTL_MS = 10_000;
// CSI, OSC and charset escapes; gh colours and moves the cursor even in a PTY.
const ANSI = /\u001b\[[0-9;?]*[ -/]*[@-~]|\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)|\u001b[()][A-Za-z0-9]/g;
// "First copy your one-time code: XXXX-XXXX", or, with gh's clipboard option,
// "One-time code (XXXX-XXXX) copied to clipboard".
const CODE = /one-time code(?::\s*|\s*\()([A-Z0-9-]{6,})/i;
const DEVICE_URL = /(https:\/\/github\.com\/login\/device\S*)/;

interface ActiveLogin {
	/** gh's arguments: a sign-in, or a scope added to the one there is. */
	args: readonly string[];
	pty: PtyHandle | null;
	output: string;
	answeredGitPrompt: boolean;
	pressedEnter: boolean;
	opened: boolean;
	timer: NodeJS.Timeout | undefined;
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

export class GithubAuthService {
	readonly #deps: GithubAuthDeps;
	#state: GithubAuthState = EMPTY_GITHUB_AUTH_STATE;
	#login: ActiveLogin | null = null;
	#check: Promise<void> | null = null;
	#checkedAt = 0;

	constructor(deps: GithubAuthDeps) {
		this.#deps = deps;
	}

	state(): GithubAuthState {
		return this.#state;
	}

	#set(patch: Partial<GithubAuthState>): void {
		this.#state = { ...this.#state, ...patch };
		this.#deps.onState(this.#state);
	}

	/** Re-read gh and git; a recent check is reused unless `force`, a running one is shared. */
	async refresh(force = false): Promise<GithubAuthState> {
		if (!force && this.#check) await this.#check;
		else if (force || Date.now() - this.#checkedAt >= CHECK_TTL_MS || this.#state.status === null) {
			const previous = this.#check ?? Promise.resolve();
			const check = previous.then(() => this.#runCheck());
			this.#check = check;
			try {
				await check;
			} finally {
				if (this.#check === check) this.#check = null;
			}
		}
		return this.#state;
	}

	async #runCheck(): Promise<void> {
		this.#set({ checking: true });
		try {
			const [gh, git] = await Promise.all([this.#deps.resolveGh(), this.#deps.resolveGit()]);
			const { identity, status } = await authCheck(await this.#tools(gh, git));
			this.#checkedAt = Date.now();
			this.#set({
				checking: false,
				identity,
				status,
				error: this.#state.error?.action === "check" ? null : this.#state.error,
			});
		} catch (error) {
			this.#set({ checking: false, error: { action: "check", message: message(error) } });
		}
	}

	/** The request's gh and git (null for one not found), run in the home folder. */
	async #tools(gh: string | null, git: string | null): Promise<AuthTools> {
		const [ghRunner, gitRunner] = await Promise.all([gh, git].map(bin => (bin ? this.#deps.runner(bin) : null)));
		return { gh: ghRunner, git: gitRunner, cwd: this.#deps.home };
	}

	/**
	 * A device-code sign-in; with `scopes: "project"` gh's sign-in gains the project scope Agents › GitHub › Projects
	 * needs (`gh auth refresh`, the same code and page; Orca `GhAuthErrorHelp.tsx`).
	 */
	async startLogin(scopes?: "project"): Promise<GithubAuthState> {
		// A second click while gh installs for the first one keeps that install: it continues on its own.
		if (this.#login && this.#state.flow?.state === "installing") return this.#state;
		this.cancelLogin();
		const login: ActiveLogin = {
			args: scopes === "project" ? PROJECT_SCOPE_ARGS : LOGIN_ARGS,
			pty: null,
			output: "",
			answeredGitPrompt: false,
			pressedEnter: false,
			opened: false,
			timer: undefined,
		};
		this.#login = login;
		this.#set({ flow: { state: "starting" }, identityFilled: [], error: null });
		const gh = await this.#deps.resolveGh();
		if (this.#login !== login) return this.#state;
		if (gh) return this.#launch(login, gh);
		if (!this.#deps.installGh) {
			this.#fail(login, "gh_missing");
			return this.#state;
		}
		// The connect click installs gh right now and then carries on; the install's progress is setup's gh item.
		this.#set({ flow: { state: "installing" } });
		void this.#installThenLaunch(login, this.#deps.installGh);
		return this.#state;
	}

	async #installThenLaunch(login: ActiveLogin, installGh: () => Promise<SetupItemState>): Promise<void> {
		let item: SetupItemState | null = null;
		let detail: string | undefined;
		try {
			item = await installGh();
		} catch (error) {
			detail = message(error);
		}
		if (this.#login !== login) return;
		const gh = await this.#deps.resolveGh();
		if (this.#login !== login) return;
		if (!gh) {
			// An install that ran and failed (or was cancelled) has a reason in setup's gh item; otherwise
			// nothing could install gh here (no automatic setup in this launch, no install method).
			const attempted = item?.phase === "failed" || item?.phase === "cancelled" || detail !== undefined;
			this.#fail(login, attempted ? "gh_install_failed" : "gh_missing", detail);
			return;
		}
		// The card shows the new gh's version while the sign-in goes on.
		void this.refresh(true);
		this.#set({ flow: { state: "starting" } });
		await this.#launch(login, gh);
	}

	async #launch(login: ActiveLogin, gh: string): Promise<GithubAuthState> {
		let pty: PtyHandle;
		try {
			pty = await this.#deps.pty({
				application: gh,
				args: [...login.args],
				cwd: this.#deps.home,
				env: await this.#deps.loginEnv(),
			});
		} catch (error) {
			if (this.#login === login) this.#fail(login, "spawn_failed", message(error));
			return this.#state;
		}
		if (this.#login !== login) {
			pty.kill();
			return this.#state;
		}
		login.pty = pty;
		login.timer = setTimeout(() => this.#fail(login, "timeout"), this.#deps.loginTimeoutMs ?? LOGIN_TIMEOUT_MS);
		void this.#pump(login, pty);
		return this.#state;
	}

	async #pump(login: ActiveLogin, pty: PtyHandle): Promise<void> {
		for (;;) {
			let chunk: PtyChunk;
			try {
				chunk = await pty.read();
			} catch (error) {
				chunk = { data: "", exited: true, error: message(error) };
			}
			if (this.#login !== login) return;
			if (chunk.data) this.#output(login, chunk.data);
			if (chunk.exited) {
				await this.#exited(login, chunk);
				return;
			}
		}
	}

	#output(login: ActiveLogin, data: string): void {
		login.output = (login.output + data.replace(ANSI, "").replace(/\r/g, "")).slice(-OUTPUT_LIMIT);
		// Accept gh's default: Git operations use the GitHub credentials.
		if (!login.answeredGitPrompt && /Authenticate Git with your GitHub credentials/i.test(login.output)) {
			login.answeredGitPrompt = true;
			login.pty?.write("\r");
		}
		const code = CODE.exec(login.output)?.[1];
		if (code && this.#state.flow?.state === "starting") {
			const url = DEVICE_URL.exec(login.output)?.[1] ?? DEFAULT_DEVICE_URL;
			this.#set({ flow: { state: "code", code, url, opened: login.opened } });
		}
		this.#pressEnterToOpen(login);
	}

	#pressEnterToOpen(login: ActiveLogin): void {
		if (login.pressedEnter || !login.opened || !/Press Enter to open/i.test(login.output)) return;
		login.pressedEnter = true;
		login.pty?.write("\r");
	}

	/**
	 * The user asked for the GitHub page (the renderer opens it): release gh's
	 * "Press Enter to open" pause, after which gh polls for the approval. gh's own
	 * browser launcher is a no-op (`loginEnv`), so nothing opens twice.
	 */
	openLogin(): GithubAuthState {
		const login = this.#login;
		const flow = this.#state.flow;
		if (!login || flow?.state !== "code") return this.#state;
		login.opened = true;
		this.#set({ flow: { ...flow, opened: true } });
		this.#pressEnterToOpen(login);
		return this.#state;
	}

	async #exited(login: ActiveLogin, chunk: PtyChunk): Promise<void> {
		clearTimeout(login.timer);
		login.pty = null;
		if (chunk.exitCode !== 0) {
			const tail = login.output.trim().split("\n").filter(Boolean).slice(-3).join("\n");
			this.#fail(login, "exited", chunk.error || tail || `gh exited with code ${chunk.exitCode ?? "?"}`);
			return;
		}
		const state = await this.refresh(true);
		if (this.#login !== login) return;
		if (!state.status?.authenticated) {
			this.#fail(login, "not_signed_in");
			return;
		}
		this.#login = null;
		this.#set({ flow: { state: "success", login: state.status.login } });
		await this.fillIdentity();
	}

	#fail(login: ActiveLogin, reason: GithubLoginFailure, detail?: string): void {
		if (this.#login !== login) return;
		clearTimeout(login.timer);
		login.pty?.kill();
		this.#login = null;
		this.#set({ flow: { state: "failed", reason, ...(detail ? { detail } : {}) } });
	}

	/** End the live sign-in (if any) and forget it; one that waits on gh's install stops that install too. */
	cancelLogin(): GithubAuthState {
		const login = this.#login;
		if (!login) return this.#state;
		if (this.#state.flow?.state === "installing") this.#deps.cancelGhInstall?.();
		clearTimeout(login.timer);
		login.pty?.kill();
		this.#login = null;
		if (githubLoginLive(this.#state.flow)) this.#set({ flow: null });
		return this.#state;
	}

	async #act(action: GithubAuthAction, work: () => Promise<void>): Promise<GithubAuthState> {
		this.#set({ busy: action, error: null });
		try {
			await work();
			this.#set({ busy: null });
		} catch (error) {
			this.#set({ busy: null, error: { action, message: message(error) } });
		}
		return this.#state;
	}

	/** Set git's `user.name` / `user.email` from the signed-in account, each only while empty. */
	fillIdentity(): Promise<GithubAuthState> {
		return this.#act("identity", async () => {
			const [gh, git] = await Promise.all([this.#deps.resolveGh(), this.#deps.resolveGit()]);
			this.#set(await authFillIdentity(await this.#tools(gh, git)));
		});
	}

	logout(): Promise<GithubAuthState> {
		this.cancelLogin();
		return this.#act("logout", async () => {
			await authLogout(await this.#tools(await this.#deps.resolveGh(), null), this.#state.status?.login ?? null);
			this.#set({ flow: null, identityFilled: [] });
			await this.refresh(true);
		});
	}

	/** Make another already signed-in account active (`gh auth switch`). */
	switchAccount(login: unknown): Promise<GithubAuthState> {
		return this.#act("switch", async () => {
			if (typeof login !== "string" || !this.#state.status?.otherAccounts.includes(login))
				throw new Error(`Not a signed-in GitHub account: ${String(login)}`);
			this.cancelLogin();
			await authSwitch(await this.#tools(await this.#deps.resolveGh(), null), login);
			this.#set({ flow: null, identityFilled: [] });
			await this.refresh(true);
		});
	}

	/** Read (`star` false) or set (`star` true) the account's star on Momo's repository. */
	async productStar(star: boolean): Promise<GithubStarState> {
		const gh = await this.#deps.resolveGh();
		if (!gh) return { starred: null, error: "gh_missing" };
		if (!this.#state.status?.authenticated) await this.refresh(false);
		if (!this.#state.status?.authenticated) return { starred: null, error: "not_signed_in" };
		try {
			return { starred: await repoStar(await this.#tools(gh, null), PRODUCT_REPO, star), error: null };
		} catch (cause) {
			return { starred: null, error: "failed", message: message(cause) };
		}
	}

	dispose(): void {
		this.cancelLogin();
	}
}
