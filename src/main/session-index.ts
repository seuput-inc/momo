/**
 * This computer's saved sessions: the list (stock storage under omp's Bun, without a live tab), a session's GUI chat
 * label, deletion, moves, content search, and the change reports that keep the sidebar current.
 *
 * What reads the sessions tree by Momo's own rules is in the core process (`native/momo/crates/agentctl/src/sessions`):
 * the one recursive watch of the tree with its settle, the legacy chat flag read from a session file's head once per
 * session id, which rows are kept, and search text and excerpts. Main asks stock for the list and applies tombstones
 * and the window's folder filter. The shared numbered copy uses the same order and diff as the page.
 */
import { join, resolve } from "node:path";
import { z } from "zod";
import { isWithinSessionsRoot } from "../../resources/gui-bridge/stock-helper/session-path";
import type { ResumeHandle } from "../shared/agent-backends";
import { codedError } from "../shared/ipc-error-codes";
import type { IpcAgentBackendId, SessionContentMatch, SessionInfo, SessionKind } from "../shared/ipc-types";
import { isNativeSessionId, type NativeSessionDeleteTarget } from "../shared/native-session";
import type { AgentMessage } from "../shared/rpc-types";
import {
	type CatalogRead,
	compareSessionRows,
	type SessionListDelta,
	type VersionedSessionList,
} from "../shared/session-list-delta";
import { isWslSessionRef, requireFileSession } from "../shared/wsl-session-ref";
import { agentDir } from "./agent-paths";
import { directoryExists } from "./canonical-cwd";
import { core } from "./core/process";
import { deletedSessions } from "./deleted-sessions";
import { deleteNativeSessionJournalDetailed } from "./native-session-delete";
import { OmpUnavailableError } from "./omp-availability";
import type { AgentSessionRow } from "./remote/agent-session-list";
import type { LeasePoll } from "./session-free";
import { SessionListShare } from "./session-list-share";
import { type Pace, readPace } from "./session-pace";
import { defaultScratchRoot } from "./session-scratch";
import { StockSessionStore, wslListedAnswer } from "./session-store";

/**
 * The OS starts delivering a moment after the watch is made: a file written in that moment is never reported, so the
 * shared list (read once per change) is read once more this long after the watch starts.
 */
const WATCH_WARMUP_MS = 2000;

/** The core's events and answers for an index (`sessions/mod.rs`). */
const watchingEvent = z.object({ index: z.string(), watching: z.boolean(), missed: z.boolean() });
const changedEvent = z.object({ index: z.string(), names: z.array(z.string()).nullable() });
const listedAnswer = z.object({
	listed: z.array(z.object({ row: z.number(), chat: z.boolean(), botChatId: z.string().optional() })),
});
const kindAnswer = z.object({ chat: z.boolean().nullable() });
const wslRegistration = z.object({ cwd: z.string().min(1) });

let indexes = 0;

export class SessionIndex {
	/** This index's name in the core, which holds its watch and the chat flags it read. */
	readonly #id = `${process.pid}.${++indexes}`;
	/** Between `start()` and `stop()`. */
	#started = false;
	/** The core's events this index listens to while started. */
	#subscriptions: Array<() => void> = [];
	/** Whether the core says the tree is watched now. */
	#watching = false;
	/** The core (its generation) the watch was asked of (a core that ends takes its watches with it); null: none, or the ask failed. */
	#watchCore: number | null = null;
	/** Whether a watch was asked for since `start()`: a second ask means an earlier watch was lost. */
	#asked = false;
	/** Changes may have gone unseen between two watches: reported as "anything" once the tree is watched again. */
	#missed = false;
	/** A core that restarted needs stock's list again before it can search those rows. */
	#listedGeneration: number | null = null;
	#sessionsDir: string;
	#cwd: string;
	/** The record of the GUI's chat sessions (`session-kinds.ts`), which the core reads while it labels rows; null: none. */
	#kindsFile: string | null;
	#store: StockSessionStore;
	readonly #wslProfile?: string;
	readonly #profileRoot: string | null;
	/** The global list, read once per change while the tree is watched and shared by every asker. */
	readonly #share = new SessionListShare(() => this.#readAll());
	#warmup: NodeJS.Timeout | undefined;
	/** A read-only batch from agent control's close and open-call journals. */
	personClosedChildren?: () => Promise<Array<[path: string, opener: string, at: number]>>;
	readRestoredFamilies?: () => Promise<Array<[path: string, opener: string | null]>>;
	readonly #restoredFamilies = new Map<string, string | null>();
	#held: ReadonlySet<string> = new Set();

	/**
	 * The watch reported a session file, or a project or session directory, that appeared, changed or vanished, once its
	 * writes settled; without a path, anything may have changed.
	 */
	onChange: ((path?: string) => void) | null = null;

	/** Sidebar folder facts follow the same visible native journals and live lanes that paired devices list. */
	onOwnerCatalog?: (sessions: readonly SessionInfo[]) => void;
	onNativeChanged?: () => void;
	/**
	 * The global list changed: `delta` turns the last version into the new one; null when there was no list to compare
	 * with, and whoever shows it asks (`SessionListShare.onChange`).
	 */
	onListChange: ((delta: SessionListDelta | null) => void) | null = null;

	constructor(
		sessionsDir: string | undefined,
		cwd: string,
		kindsFile: string | null = null,
		bridgeDir = resolve("resources/gui-bridge"),
		wslProfile?: string,
		private readonly bots?: { root: string; file: string },
		profileRoot: string | null = null,
		private readonly canListStock = () => true,
		private readonly scratchRoot = defaultScratchRoot(),
	) {
		this.#sessionsDir = sessionsDir ?? join(agentDir(), "sessions");
		this.#cwd = resolve(cwd);
		this.#kindsFile = kindsFile;
		this.#wslProfile = wslProfile;
		this.#profileRoot = profileRoot ? resolve(profileRoot) : null;
		this.#store = new StockSessionStore(this.#sessionsDir, bridgeDir, this.#id);
		this.#share.onChange = delta => this.onListChange?.(delta);
		this.#share.onPublication = list => {
			if (list.sessions.length) this.#listedGeneration = core().generation;
		};
	}

	async ownerCatalog(device: string, lanes: unknown[]): Promise<CatalogRead> {
		const stock = await this.listKnown().catch(() => null);
		let saved = stock ?? this.#share.held()?.sessions ?? [];
		if (!stock && this.#wslProfile) {
			try {
				const answer = await core().call("sessions.wslRows", { profile: this.#wslProfile });
				saved = [...saved.filter(row => !isWslSessionRef(row.path)), ...wslListedAnswer.parse(answer.result).rows];
			} catch {
				// Stock is already unready. Keep its last known rows while native journals and live lanes still list.
			}
		}
		const { result } = await core().call<CatalogRead>("sessions.ownerCatalog", {
			profile: this.#profileRoot,
			bots: this.bots,
			device,
			stockReady: stock !== null,
			stock: saved,
			lanes,
		});
		const sessions = this.visibleInScope(result.sessions, "global").sort(compareSessionRows);
		this.onOwnerCatalog?.(sessions);
		return { ...result, sessions };
	}

	async #agentNativeRows(
		hidden: ReadonlySet<string>,
		search?: { query: string; paths: string[] },
		signal?: AbortSignal,
	) {
		if (!this.#profileRoot || !this.bots) return [];
		return (
			await core().call<(AgentSessionRow & SessionContentMatch)[]>(
				"sessions.agentNativeRows",
				{
					profile: this.#profileRoot,
					bots: this.bots,
					hidden: [...hidden],
					search,
				},
				{ signal },
			)
		).result;
	}

	async listStored(
		hidden: ReadonlySet<string>,
		scope: "local" | "global" = "global",
		cwd?: string,
	): Promise<AgentSessionRow[] | null> {
		const [stock, native] = await Promise.all([this.listKnown(), this.#agentNativeRows(hidden)]);
		if (!stock && !native.length) return null;
		return this.visibleInScope([...(stock ?? []), ...native], scope, cwd).sort(compareSessionRows);
	}

	async searchStored(query: string, paths: string[], hidden: ReadonlySet<string>, signal?: AbortSignal) {
		const visible = paths.filter(path => !hidden.has(path));
		const native = new Set(visible.filter(path => path.startsWith("momo-journal:")));
		const [stock, journals] = await Promise.all([
			this.searchContent(
				query,
				visible.filter(path => !native.has(path)),
				signal,
			),
			native.size ? this.#agentNativeRows(hidden, { query, paths: [...native] }, signal) : [],
		]);
		return [...stock, ...journals.map(({ path, snippet }) => ({ path, snippet }))];
	}

	async editNativeJournal(sessionRef: string, action: { op: "delete" } | { op: "rename"; title: string }) {
		await core().call("sessions.editNativeJournal", {
			profile: this.#profileRoot,
			bots: this.bots,
			sessionRef,
			...action,
		});
		this.onNativeChanged?.();
	}

	async wakeResume(sessionRef: string) {
		return (
			await core().call<ResumeHandle | null>("sessions.wakeResume", {
				profile: this.#profileRoot,
				bots: this.bots,
				sessionRef,
			})
		).result;
	}

	async nativeResume(sessionRef: string) {
		const { result } = await core().call<{
			backend: IpcAgentBackendId;
			resumeHandle: { nativeId: string; cwd: string; metadata: { accountId: string } };
			model?: string;
		} | null>("sessions.nativeResume", { profile: this.#profileRoot, bots: this.bots, sessionRef });
		if (!result) throw codedError("session_not_open", "This conversation is available as read-only history.");
		return result;
	}

	async orphanedBotFolders(folders: string[]): Promise<string[]> {
		if (!this.bots || !folders.length) return [];
		return (await core().call<string[]>("sessions.orphanedBotFolders", { bots: this.bots, folders })).result;
	}

	/** Only the app-owned index can select an IPC search cache or supply the single-window fallback folder. */
	get ipcFacts() {
		this.#share.expose(`index:${this.#id}`);
		return {
			index: this.#id,
			kinds: this.#kindsFile,
			scratchRoot: this.scratchRoot,
			defaultCwd: this.#cwd,
			processCwd: process.cwd(),
			sessionsRoot: resolve(this.#sessionsDir),
		};
	}

	/** Sessions root watched by this index (plan files live in per-session artifact dirs beneath it). */
	get sessionsDir(): string {
		return this.#sessionsDir;
	}

	/**
	 * Starts watching: the core's one recursive OS watch of the whole tree (FSEvents on macOS, ReadDirectoryChangesW
	 * on Windows; why never a watch per directory: `sessions/source.rs`). A root that is not there yet (omp has saved
	 * no session) is looked for every second and watched once it is made. The OS starts delivering a moment after
	 * the watch is made: every reader lists the sessions when it opens, and the shared list is read once more after
	 * {@link WATCH_WARMUP_MS} for a file written in that moment.
	 */
	start(): void {
		if (this.#started) return;
		this.#started = true;
		const events = core();
		this.#subscriptions = [
			events.on("accounts.changed", () => this.onNativeChanged?.()),
			events.on("sessions.nativeChanged", data => {
				if ((data as { index?: string })?.index === this.#id) this.onNativeChanged?.();
			}),
			events.on("sessions.watching", data => this.#onWatching(data)),
			events.on("sessions.changed", data => this.#onChanged(data)),
			// A core that started after the one the watch was asked of holds no watch.
			events.on("ready", () => this.#watched()),
		];
		this.#watch();
	}

	/** Asks the core to watch the tree; it says when the watch began (`sessions.watching`). */
	#watch(): void {
		// Not the first ask: the watch before it ended with its core or never began, and what changed meanwhile is only
		// seen by a fresh list.
		this.#missed ||= this.#asked;
		this.#asked = true;
		this.#watching = false;
		const asked = core().call("sessions.watch", {
			index: this.#id,
			root: resolve(this.#sessionsDir),
			wslProfile: this.#wslProfile,
			...(this.#profileRoot && { profile: this.#profileRoot }),
		});
		const generation = core().generation;
		this.#watchCore = generation;
		asked.catch((error: unknown) => {
			console.warn(
				`[session-index] not watching ${this.#sessionsDir}: ${error instanceof Error ? error.message : String(error)}`,
			);
			// Unwatched, so every ask reads; the next ask (or the next core) asks for the watch again.
			if (this.#watchCore === generation) this.#watchCore = null;
		});
	}

	/**
	 * Whether the tree is watched now. The core that held the watch may be gone (a core restarts on its next request,
	 * without its watches), or the ask may have failed: the watch is asked for again.
	 */
	#watched(): boolean {
		if (!this.#started) return false;
		if (this.#watchCore === null || core().generation !== this.#watchCore) {
			this.#watch();
			return false;
		}
		return this.#watching;
	}

	/** The core's watch of this index began (`watching`), or ended by itself and is being tried again. */
	#onWatching(data: unknown): void {
		const event = watchingEvent.safeParse(data);
		if (!event.success || event.data.index !== this.#id || !this.#started) return;
		this.#watching = event.data.watching;
		clearTimeout(this.#warmup);
		if (!event.data.watching) {
			// What had not settled yet is never reported, and nothing is until the tree is watched again.
			this.#notifyChange();
			return;
		}
		// A list nobody read yet is read whole by its first reader, after this moment anyway.
		this.#warmup = setTimeout(() => this.#share.held() && this.#share.changed(), WATCH_WARMUP_MS);
		this.#warmup.unref?.();
		// What was written while nothing watched (before the root was made, between two watches) is only seen by a
		// fresh list.
		if (event.data.missed || this.#missed) {
			this.#missed = false;
			this.#notifyChange();
		}
	}

	/**
	 * The core's report: session files, or project or session directories, that appeared, changed or vanished, once
	 * their writes settled (every path due at the same moment in one report); no names when the OS dropped changes
	 * (a Windows buffer overflow, FSEvents asking for a rescan), so anything may have changed.
	 */
	#onChanged(data: unknown): void {
		const event = changedEvent.safeParse(data);
		if (!event.success || event.data.index !== this.#id || !this.#started) return;
		const { names } = event.data;
		if (names === null) {
			this.#notifyChange();
			return;
		}
		for (const name of names) this.onChange?.(join(this.#sessionsDir, name));
		this.#share.changed();
	}

	stop(): void {
		this.#started = false;
		for (const unsubscribe of this.#subscriptions.splice(0)) unsubscribe();
		clearTimeout(this.#warmup);
		this.#watching = false;
		this.#watchCore = null;
		this.#asked = false;
		this.#missed = false;
		// Only a running core holds anything of this index: none is started to forget nothing.
		if (core().generation !== 0) {
			core()
				.call("sessions.close", { index: this.#id })
				.catch(() => {
					// A core that ended has forgotten it already.
				});
		}
		this.#store.stop();
		this.#listedGeneration = null;
	}

	/**
	 * @param scope "local" filters to sessions whose cwd matches `cwd`.
	 * @param cwd The calling window's cwd for "local" filtering. Defaults to the
	 *   index's own cwd (single-window behavior); multi-window callers pass their
	 *   own so each window sees only its project's sessions.
	 */
	async list(scope: "local" | "global", cwd?: string): Promise<SessionInfo[]> {
		return this.visibleInScope((await this.listShared()).sessions, scope, cwd);
	}

	/** Compact projection for the core. A replacement core must repopulate its search allowlist first. */
	async sessionFolders() {
		if (this.#listedGeneration !== null && this.#listedGeneration !== core().generation) this.#share.stale();
		const { sessions } = await this.listShared();
		return sessions.map(({ cwd, path }) => ({ cwd, sessionPath: path }));
	}

	/** Every session, or null while none can be read (no usable omp yet): for a reader that drops what is absent. */
	async listKnown(): Promise<SessionInfo[] | null> {
		const { version, sessions } = await this.listShared();
		return version ? this.visibleInScope(sessions, "global") : null;
	}

	visibleInScope<T extends SessionInfo>(sessions: readonly T[], scope: "local" | "global", cwd?: string): T[] {
		const localCwd = cwd !== undefined ? resolve(cwd) : this.#cwd;
		const inScope = sessions.filter(
			info => scope === "global" || (info.cwd != null && resolve(info.cwd) === localCwd),
		);
		// A file a stray writer put back after its session was deleted is not that session coming back.
		const deleted = deletedSessions().which(inScope.map(info => info.path));
		return inScope.filter((_, at) => !deleted[at]);
	}

	/**
	 * The global list and its version, read once per change and shared (the rows are the copy every asker gets: never
	 * changed in place). Unwatched (no root yet, a watch that ended, a core that could not start, an index never
	 * started) nothing says when a file changes, so every ask reads.
	 */
	async listShared(): Promise<VersionedSessionList> {
		if (!this.#watched()) this.#share.stale();
		try {
			return await this.#share.current();
		} catch (error) {
			// No usable omp yet (machine setup is on it): nothing to list, and nothing failed. Main signals a change once
			// omp is usable (`relist`), and the readers list again; a version no change names makes them ask then.
			if (error instanceof OmpUnavailableError) return { version: "", sessions: [] };
			throw error;
		}
	}

	/** Something listed may have changed with no file event (omp became usable, a rename went through stock): read again. */
	relist(): void {
		this.#share.changed();
	}

	/** The pool's explicit local openers span all windows. Receipts fill only missing parents. */
	async restoreFamilies(localOpeners: () => ReadonlyMap<string, string>): Promise<void> {
		if (!this.readRestoredFamilies || this.#held.size === 0) return;
		const explicit = localOpeners();
		for (const path of this.#held) this.#restoredFamilies.set(path, explicit.get(path) ?? null);
		this.relist();
		const remaining = new Map(await this.readRestoredFamilies());
		for (const path of this.#restoredFamilies.keys()) {
			const opener = remaining.get(path);
			if (opener === undefined) this.#restoredFamilies.delete(path);
			else this.#restoredFamilies.set(path, explicit.get(path) ?? opener);
		}
		this.relist();
	}

	/** A reopen can change a closed child's row before it writes its first new message. */
	heldSessionsChanged(held: ReadonlySet<string>): void {
		const before = this.#held;
		this.#held = held;
		let changed = before.size !== held.size;
		for (const path of before) {
			if (held.has(path)) continue;
			this.#restoredFamilies.delete(path);
			changed = true;
		}
		if (changed) this.relist();
	}

	async #readAll(): Promise<SessionInfo[]> {
		if (!this.#wslProfile) return this.#readStock();
		const [stock, answer] = await Promise.all([
			this.#readStock(),
			core().call("sessions.wslRows", { profile: this.#wslProfile }),
		]);
		const { rows } = wslListedAnswer.parse(answer.result);
		if (!rows.length) return stock;
		const deleted = deletedSessions().which(rows.map(row => row.path));
		return stock.concat(rows.filter((_, index) => !deleted[index])).sort(compareSessionRows);
	}

	/**
	 * Every session file once (deleted ones never), chat-labelled, newest first, one row per session id: stock moves
	 * sessions between its old and new directory names for a cwd (`-AiProject-x` → `home-x-<hash>`), and meanwhile one
	 * id is a file in both; the core keeps the first, which in this order is the newest copy, and reads each kept
	 * file's legacy chat flag.
	 */
	async #readStock(): Promise<SessionInfo[]> {
		const stored = this.canListStock() ? await this.#store.list() : [];
		const deleted = deletedSessions().which(stored.map(info => info.path));
		const infos = stored.filter((_, at) => !deleted[at]);
		if (infos.length === 0 && (this.#listedGeneration === null || core().generation === 0)) {
			this.#listedGeneration = null;
			return infos;
		}
		infos.sort(compareSessionRows);
		const { result, generation } = await core().call("sessions.listed", {
			index: this.#id,
			root: resolve(this.#sessionsDir),
			bots: this.bots,
			rows: infos.map(({ path, id, cwd, botChatId, botId }) => ({
				path,
				id,
				cwd,
				botChatId: botChatId ?? botId,
			})),
			kinds: this.#kindsFile,
		});
		const fates = await this.personClosedChildren?.();
		const closed = new Map(fates?.map(([path, opener, at]) => [path, { opener, at }]));
		this.#listedGeneration = generation;
		return listedAnswer.parse(result).listed.flatMap(({ row, chat, botChatId }) => {
			const info = infos[row];
			if (!info) return [];
			if (botChatId) info.botChatId = botChatId;
			else if (this.bots && (info.botChatId || info.botId || info.isBot)) {
				delete info.botChatId;
				delete info.botId;
				delete info.isBot;
			}
			if (chat) {
				info.kind = "chat";
				return [info];
			}
			if (this.#held.has(info.path)) {
				const opener = this.#restoredFamilies.get(info.path) ?? null;
				return [{ ...info, restoredFamily: info.promptOriginDevice ? null : opener }];
			}
			const fate = closed.get(info.path);
			if (!info.promptOriginDevice && fate && Date.parse(info.modified) <= fate.at)
				return [{ ...info, openedBySession: fate.opener, personClosedChild: true }];
			return [info];
		});
	}

	/**
	 * GUI chat labels are an overlay: stock sessions have no chat-kind concept. The core reads the GUI's record of chat
	 * sessions and, for older files, the legacy flag in the header that stock's listing deliberately does not expose.
	 * Only this presentation overlay is read there, never stock metadata or lifecycle.
	 */
	async kindFor(sessionPath: string): Promise<SessionKind> {
		if (isWslSessionRef(sessionPath)) return "agent";
		try {
			const infos = await this.#store.listDirectory(sessionPath);
			const info = infos.find(row => resolve(row.path) === resolve(sessionPath));
			if (!info) return "agent";
			const { result } = await core().call("sessions.kind", {
				path: resolve(sessionPath),
				id: info.id,
				kinds: this.#kindsFile,
			});
			return kindAnswer.parse(result).chat === true ? "chat" : "agent";
		} catch {
			return "agent";
		}
	}

	/**
	 * The folder a stored session belongs in: the cwd its file records (stock's header), or null when the file records
	 * none. A failed read throws: an opener that took it for "none" would fall back to another folder (the main
	 * checkout), the one thing a reopen must never do.
	 */
	async recordedCwd(sessionPath: string): Promise<string | null> {
		if (isWslSessionRef(sessionPath)) {
			if (!this.#wslProfile) throw codedError("wsl_session_unavailable", "WSL host unavailable");
			const answer = await core().call("sessions.wslLookup", { profile: this.#wslProfile, sessionRef: sessionPath });
			return wslRegistration.parse(answer.result).cwd;
		}
		const infos = await this.#store.listDirectory(sessionPath);
		return infos.find(row => resolve(row.path) === resolve(sessionPath))?.cwd || null;
	}

	async deleteSession(sessionPath: string, nativeTarget?: NativeSessionDeleteTarget): Promise<void> {
		requireFileSession(sessionPath);
		if (isNativeSessionId(sessionPath)) {
			if (!this.#profileRoot) {
				throw codedError("invalid_session_path", "Native session journal root unavailable");
			}
			const deleted = await deleteNativeSessionJournalDetailed(sessionPath, nativeTarget, this.#profileRoot);
			const forget = [sessionPath, deleted.journalRef];
			if (deleted.pendingNativeId) forget.push(deleted.pendingNativeId);
			if (deleted.pendingJournalRef) forget.push(deleted.pendingJournalRef);
			this.#forgetText(forget);
			this.onNativeChanged?.();
			this.#notifyChange();
			return;
		}
		const target = this.#stockFile(sessionPath);
		await this.#store.delete(target);
		this.#forgetText([target]);
		this.#notifyChange();
	}

	/** Whether another live omp process owns this computer's stored session (stock's ownership lease). */
	async ownedElsewhere(sessionPath: string, requireFreeLease = false): Promise<boolean> {
		const target = this.#localStockPath(sessionPath);
		return target ? this.#store.owned(target, requireFreeLease) : requireFreeLease;
	}

	async pollOwner(sessionPath: string, started: number): Promise<LeasePoll> {
		const target = this.#localStockPath(sessionPath);
		return target ? this.#store.pollOwner(target, started) : "free";
	}

	#localStockPath(sessionPath: string): string | null {
		requireFileSession(sessionPath);
		const target = resolve(sessionPath);
		return isWithinSessionsRoot(target, this.#sessionsDir) ? target : null;
	}

	/** A stored session's transcript, read-only (the control tools' `momo_session_read` of a session no tab holds). */
	async readMessages(sessionPath: string, imageRefs?: boolean, hidden?: readonly string[]): Promise<AgentMessage[]> {
		if (sessionPath.startsWith("momo-journal:"))
			return (
				await core().call<AgentMessage[]>("sessions.nativeHistory", {
					profile: this.#profileRoot,
					bots: this.bots,
					sessionRef: sessionPath,
					hidden,
				})
			).result;
		return this.#store.messages(this.#stockFile(sessionPath), imageRefs);
	}

	/** The pace of a stored session's journal (session-pace.ts); undefined when it cannot be read. */
	async pace(sessionPath: string): Promise<Pace | undefined> {
		return readPace(this.#stockFile(sessionPath));
	}

	#stockFile(sessionPath: string): string {
		const target = this.#localStockPath(sessionPath);
		if (!target) {
			throw codedError("invalid_session_path", "Invalid session path");
		}
		return target;
	}

	/** Move a stored session to another project folder (stock `SessionManager.moveTo`); returns its new path. */
	async moveSession(sessionPath: string, cwd: string): Promise<string> {
		const source = this.#stockFile(sessionPath);
		const target = resolve(cwd);
		if (!(await directoryExists(target))) throw codedError("not_a_directory", `Not a directory: ${target}`);
		const moved = await this.#store.move(source, target);
		this.#forgetText([source, moved]);
		this.#notifyChange();
		return moved;
	}

	#forgetText(paths: string[]): void {
		if (this.#listedGeneration !== null)
			core().push("sessions.forgetText", { index: this.#id, paths }, undefined, this.#listedGeneration);
	}

	/** Search only the caller's subset of stock's listed rows; file text stays in the core. */
	async searchContent(query: string, candidatePaths: string[], signal?: AbortSignal): Promise<SessionContentMatch[]> {
		if (!query.trim() || !candidatePaths.length) return [];
		if (this.#listedGeneration !== core().generation) {
			this.#share.stale();
			if (!(await this.listShared()).version) return [];
		}
		if (this.#listedGeneration === null) return [];
		// The normal core JSON encoder replaces lone surrogates. A JS substring can match either half of a pair.
		const wireQuery = query.isWellFormed()
			? query
			: Array.from({ length: query.length }, (_, i) => query.charCodeAt(i));
		return (
			await core().call<SessionContentMatch[]>(
				"sessions.search",
				{ index: this.#id, query: wireQuery, paths: candidatePaths },
				// A search reads its batches to completion even on a large tree, not just until the usual RPC deadline.
				{ generation: this.#listedGeneration, timeoutMs: 0x7fff_ffff, ...(signal ? { signal } : {}) },
			)
		).result;
	}

	/** Anything may have changed. */
	#notifyChange(): void {
		this.onChange?.();
		this.#share.changed();
	}
}
