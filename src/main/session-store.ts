import { isAbsolute } from "node:path";
import { z } from "zod";
import type { SessionInfo } from "../shared/ipc-types";
import type { AgentMessage } from "../shared/rpc-types";
import { canonicalCwd } from "./canonical-cwd";
import { core } from "./core/process";
import type { LeasePoll } from "./session-free";
import { configureStockHelper, stockHelperHost, stockHelperRequest, stopStockHelper } from "./stock-helper";

const sessionRows = z.array(
	z.object({
		path: z.string(),
		id: z.string(),
		title: z
			.string()
			.nullish()
			.transform(value => value ?? null),
		cwd: z.string(),
		created: z.string(),
		modified: z.string(),
		messageCount: z.number(),
		size: z.number(),
		status: z.enum(["complete", "interrupted", "aborted", "error", "pending", "unknown"]).default("unknown"),
		firstMessage: z.string(),
		parentSessionPath: z.string().optional(),
		promptOriginDevice: z.string().optional(),
	}),
);

export const wslListedAnswer = z.object({
	rows: z.array(
		sessionRows.element.omit({ parentSessionPath: true, promptOriginDevice: true }).extend({
			openedBySession: z.string().nullable(),
		}),
	),
});

const patches = z.array(
	z.object({
		row: z.number(),
		at: z.number().optional(),
		autoTitle: z.string().optional(),
		botChatId: z.string().optional(),
	}),
);

const movedSession = z.object({ sessionPath: z.string() });

/** Session wire adaptation only. Listing/deletion share the app's stock helper. */
export class StockSessionStore {
	readonly #sessionsRoot: string;
	readonly #index: string;

	constructor(sessionsRoot: string, bridgeDir: string, index: string) {
		this.#sessionsRoot = sessionsRoot;
		this.#index = index;
		configureStockHelper(bridgeDir);
	}

	list(): Promise<SessionInfo[]> {
		return this.#read("sessions.list");
	}

	listDirectory(sessionPath: string): Promise<SessionInfo[]> {
		return this.#read("sessions.list_directory", sessionPath);
	}

	/** Only a global read may evict journals not listed. */
	async #read(method: "sessions.list" | "sessions.list_directory", sessionPath?: string): Promise<SessionInfo[]> {
		const rows: SessionInfo[] = sessionRows.parse(
			await stockHelperRequest(method, { sessionsRoot: this.#sessionsRoot, sessionPath }),
		);
		// omp 19.4.1 writes the folder it runs in as it was named (`/tmp/…`) into the header, not resolved
		// (`/private/tmp/…`): each row reads with the resolved folder, as tabs, the window record and the sidebar key a
		// project (canonical-cwd.ts), or the project splits into two groups once its sessions are listed again.
		const resolved = new Map<string, string>();
		for (const row of rows) {
			if (!row.cwd || !isAbsolute(row.cwd)) continue;
			let folder = resolved.get(row.cwd);
			if (folder === undefined) {
				folder = canonicalCwd(row.cwd);
				resolved.set(row.cwd, folder);
			}
			row.cwd = folder;
		}
		const { result } = await core().call("sessions.enrich", {
			index: this.#index,
			host: stockHelperHost(),
			root: this.#sessionsRoot,
			full: method === "sessions.list",
			rows: rows.map(({ path, id, size, modified }) => ({ path, id, size, modified })),
		});
		for (const { row, at, autoTitle, botChatId } of patches.parse(result)) {
			const info = rows[row]!;
			if (at !== undefined) info.modified = new Date(at).toISOString();
			if (botChatId) info.botChatId = botChatId;
			if (autoTitle !== undefined) info.autoTitle = autoTitle;
		}
		return rows;
	}

	async delete(sessionPath: string): Promise<void> {
		await stockHelperRequest("sessions.delete", { sessionsRoot: this.#sessionsRoot, sessionPath });
	}

	/** Stock `SessionManager.moveTo` in the helper; returns the session's new path. */
	async move(sessionPath: string, cwd: string): Promise<string> {
		const result = movedSession.parse(
			await stockHelperRequest("sessions.move", { sessionsRoot: this.#sessionsRoot, sessionPath, cwd }),
		);
		return result.sessionPath;
	}

	/** A stored session's transcript (stock `loadSessionMessagesReadOnly` in the helper). */
	async messages(sessionPath: string, imageRefs?: boolean): Promise<AgentMessage[]> {
		const result = await stockHelperRequest("sessions.messages", {
			sessionsRoot: this.#sessionsRoot,
			sessionPath,
			imageRefs,
		});
		return Array.isArray(result) ? (result as AgentMessage[]) : [];
	}

	/** A trusted reopen treats every answer except a successful free lease probe as owned. */
	async owned(sessionPath: string, requireFreeLease = false): Promise<boolean> {
		const result = await stockHelperRequest("sessions.owned", {
			sessionsRoot: this.#sessionsRoot,
			sessionPath,
			requireFreeLease,
		});
		return requireFreeLease ? result !== false : result === true;
	}

	pollOwner(sessionPath: string, started: number): Promise<LeasePoll> {
		return stockHelperRequest(
			"sessions.owned",
			{ sessionsRoot: this.#sessionsRoot, sessionPath },
			{ pollStartedMs: started },
		);
	}

	stop(): void {
		stopStockHelper();
	}
}
