/**
 * The one-time move of the routines' and bots' secrets Electron `safeStorage` kept into the core's vault (#408). The
 * core owns the mail accounts, the Linear and Jira connections and the bots' Slack apps and Google sign-ins
 * (`native/momo/crates/agentctl/src/routines/accounts`), each secret in the accounts' secret vault. Before #408 main
 * kept each in `<userData>/<store dir>/<id>.bin`, encrypted by the OS keystore (`secret-files.ts`), which the core
 * cannot open.
 *
 * At each start main looks for such files. None (the usual case) touches no keystore. Otherwise it decrypts each once
 * and hands it to the core (`routines.adoptLegacySecrets`), which keeps it in its vault and deletes the file; a file
 * that no longer decrypts is handed over as `null` and dropped (its account asks for the secret again). When the
 * keystore would ask for the login password this run, every file stays for a later start, and its account reads as
 * one whose secret must be entered again.
 */
import { readdirSync } from "node:fs";
import { join } from "node:path";
import { type SecretBox, SecretFiles, SecretReadError } from "./secret-files";

/** The core's store names and the folders Electron kept their secrets in. */
const STORES = [
	{ store: "mail", dir: "mail-accounts" },
	{ store: "trackers", dir: "trackers" },
	{ store: "connectors", dir: "bot-connectors" },
] as const;

/** One core call as main makes it (`core().call(method, params).result`). */
export type RoutineSecretsCore = (
	method: "routines.adoptLegacySecrets",
	params: { userData: string; store: string; secrets: { id: string; secret: string | null }[] },
) => Promise<unknown>;

function legacyIds(dir: string): string[] {
	try {
		return readdirSync(dir)
			.filter(name => name.endsWith(".bin"))
			.map(name => name.slice(0, -".bin".length))
			.filter(id => /^[\w-]+$/.test(id));
	} catch {
		return [];
	}
}

/** Moves every legacy secret it can read now; answers how many files were handed over. Never throws. */
export async function adoptLegacyRoutineSecrets(
	userData: string,
	box: SecretBox,
	core: RoutineSecretsCore,
	log: (message: string) => void = () => {},
): Promise<number> {
	let handed = 0;
	for (const { store, dir } of STORES) {
		const folder = join(userData, dir);
		const ids = legacyIds(folder);
		if (ids.length === 0) continue;
		const files = new SecretFiles({ dir: folder, box, ids: () => ids, rememberSaved: false });
		const secrets: { id: string; secret: string | null }[] = [];
		for (const id of ids) {
			try {
				secrets.push({ id, secret: files.read(id) });
			} catch (error) {
				if (!(error instanceof SecretReadError)) throw error;
				// The keystore would ask this run: the file stays for a start that can open it.
				if (error.reason === "unreadable") secrets.push({ id, secret: null });
			}
		}
		if (secrets.length === 0) continue;
		try {
			await core("routines.adoptLegacySecrets", { userData, store, secrets });
			handed += secrets.length;
		} catch (error) {
			log(
				`The ${store} secrets did not move to the vault: ${error instanceof Error ? error.message : String(error)}`,
			);
		}
	}
	return handed;
}
