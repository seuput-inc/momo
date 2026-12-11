/** Synchronous client of the core's scratch folders and session ownership ledger. */
import { homedir } from "node:os";
import { join, normalize } from "node:path";
import { hub, sharedInstance } from "./core/hub";

const instance = sharedInstance("sessionScratch");
// A pending or failed save outlives a restart of the core. Its serialized journal is handed back only
// to a replacement owner, which resumes the write before serving the sidebar or disk care.
const unsaved = new Map<string, { owner: number; text: string }>();

/** A stable tag for SessionProcesses to journal before it opens the folder or spawns the tab. */
export function newSessionTag(): string {
	return hub().callOnce(instance, "newTag", {});
}

/** The file in userData that names every scratch folder's sessions. */
export const SESSION_SCRATCH_FILE = "session-scratch.json";

/**
 * Where the scratch folders are: short and without a space, since agents paste the path into commands.
 * `~/.cache/momo/scratch`, on Windows `%LOCALAPPDATA%\momo\scratch` (beside the managed tools).
 */
export function defaultScratchRoot(
	env: NodeJS.ProcessEnv = process.env,
	platform: NodeJS.Platform = process.platform,
	home: string = homedir(),
): string {
	return platform === "win32"
		? join(env.LOCALAPPDATA || join(home, "AppData", "Local"), "momo", "scratch")
		: join(home, ".cache", "momo", "scratch");
}

export interface ScratchRecord {
	tag: string;
	since: number;
	sessions: string[];
}

export interface SessionScratchDeps {
	log(message: string, details: Record<string, string>): void;
	now?(): number;
}

/** A session file as a key: Windows names the same file in either case and with either slash. */
export function sessionKey(path: string): string {
	const normal = normalize(path);
	return process.platform === "win32" ? normal.toLowerCase() : normal;
}

export class SessionScratch {
	readonly root: string;
	readonly #file: string;
	readonly #deps: SessionScratchDeps;

	constructor(file: string, root: string, deps: SessionScratchDeps) {
		this.#file = file;
		this.root = root;
		this.#deps = deps;
	}

	#call<T>(op: string, params: object = {}): T {
		let owner = 0;
		const reply = hub().callOnce<{
			result: T;
			folderError: string | null;
			save?: { error?: string; text: string } | null;
		}>(
			() => (owner = instance()),
			"ownership",
			() => {
				const owed = unsaved.get(this.#file);
				return {
					file: this.#file,
					root: this.root,
					op,
					...params,
					recover: owed && owed.owner !== owner ? owed.text : undefined,
				};
			},
		);
		if (reply.save) {
			unsaved.set(this.#file, { owner, text: reply.save.text });
			if (reply.save.error) this.#deps.log("scratch records not saved", { error: reply.save.error });
		} else if (reply.save === null) {
			unsaved.delete(this.#file);
		}
		if (reply.folderError) this.#deps.log("scratch folder not made", { error: reply.folderError });
		return reply.result;
	}

	dir(tag: string): string {
		return join(this.root, tag);
	}

	open(tag: string, sessionPath?: string): string | null {
		return this.#call("open", { tag, session: sessionPath, now: (this.#deps.now ?? Date.now)() });
	}

	session(tag: string, sessionPath: string): void {
		this.#call("session", { tag, session: sessionPath });
	}

	records(): ScratchRecord[] {
		return this.#call("records");
	}

	sessionsOf(folder: string): string[] | null {
		return this.#call("sessionsOf", { folder, cwd: process.cwd() });
	}

	sessionDeleted(session: string, moved: readonly string[]): string[] {
		return this.#call("sessionDeleted", { session, moved });
	}

	forget(tag: string): void {
		this.#call("forget", { tag });
	}
}
