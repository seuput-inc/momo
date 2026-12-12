/** Bind the card to this desktop. The core owns the login PTY, including Enter, cancellation and timeout. */
import { EMPTY_GITHUB_AUTH_STATE, type GithubAuthState } from "../../shared/github-auth";
import { PRODUCT_REPO } from "../../shared/product-repo";
import { CORE_EXITED, core } from "../core/process";

export class GithubAuthService {
	readonly #offExit: () => void;
	#offReady?: () => void;

	constructor(onState: (state: GithubAuthState) => void) {
		this.#offExit = core().on(CORE_EXITED, () => onState(EMPTY_GITHUB_AUTH_STATE));
	}

	bindIpc(): void {
		const bind = () => {
			void core()
				.call("gh.authBind", { repo: PRODUCT_REPO, install: true })
				.catch(() => {});
		};
		this.#offReady ??= core().on("ready", bind);
		bind();
	}

	async dispose(): Promise<void> {
		this.#offReady?.();
		this.#offExit();
		const generation = core().generation;
		if (generation) await core().call("gh.authClose", {}, { generation });
	}
}
