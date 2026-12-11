/**
 * GitHub sign-in IPC and the production wiring of GithubAuthService. The core finds gh and git along its spawn PATH
 * (the user's installs, then the managed tools directory), builds the sign-in's environment, installs a missing gh
 * through setup's gh item and pushes the card's state to every desktop window (`gh/auth/natives.rs`); main opens the
 * login PTY in the stock helper. No handler takes a command or a path from the renderer; a switch accepts only a
 * login gh itself listed.
 */
import type { GithubAuthState } from "../../shared/github-auth";
import { stockPtyLauncher } from "./pty";
import { GithubAuthService } from "./service";

/** `onState` hears the empty state when the core ended (the core pushes every other change itself). */
export function createGithubAuthService(onState: (state: GithubAuthState) => void): GithubAuthService {
	return new GithubAuthService({ pty: stockPtyLauncher, onState });
}

export function registerGithubAuthIpc(service: GithubAuthService): void {
	service.bindIpc();
}
