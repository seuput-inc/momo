/**
 * A paired host's session list as this computer keeps it: one numbered copy for every window and phone page here that
 * shows the host's section (`SessionListShare`), kept current from the host's `sessions.changed` events. A host that
 * sends what changed (`slimSessionLists`, `shared/session-list-delta.ts`) costs one small event per change and no read;
 * a change this copy cannot apply (a missed event, an older host's bare event) is read once, whoever asks first, and
 * every window here then gets what changed from it. Before, each window read the whole list from the host after every
 * change (128 KB of JSON on this Mac, 30 Oct 2026).
 */
import { z } from "zod";
import type { IpcSessionsChanged, SessionInfo } from "../../shared/ipc-types";
import {
	applySessionListDelta,
	type CatalogRead,
	compareSessionRows,
	olderSessionListVersion,
	type SessionListDelta,
	type VersionedSessionList,
} from "../../shared/session-list-delta";
import { SessionListShare } from "../session-list-share";

/** Rows cross as the host sent them; only the fields the copy and its order rest on are checked. */
const Row = z.object({ path: z.string(), modified: z.string() }).passthrough();
const sources = z.object({ stock: z.boolean(), native: z.boolean(), live: z.boolean() }).optional();
const VersionedReply = z.object({
	version: z.string(),
	sessions: z.array(Row),
	sources,
	offset: z.number().int().nonnegative().optional(),
	next: z.number().int().positive().optional(),
});
const DeltaEvent = z.object({
	sources,
	base: z.string(),
	version: z.string(),
	set: z.array(Row),
	remove: z.array(z.string()),
});

export interface HostSessionListDeps {
	/** The host's `sessions.list` read. */
	read: (params: {
		scope: "global";
		versioned: true;
		page?: { offset: number; version?: string };
	}) => Promise<unknown>;
	/** Tells this computer's windows (`SESSIONS_CHANGED` with this host's `device`). */
	broadcast: (change: IpcSessionsChanged) => void;
	/** The sessions the copy names as this host's own (`listsRef`), each time the copy changes. */
	listed?: (refs: string[]) => void;
}

export class HostSessionList {
	readonly #device: string;
	readonly #deps: HostSessionListDeps;
	readonly #share: SessionListShare;
	/** The host's version the copy holds; null when the host numbers none (an older host) or nothing was read. */
	#hostVersion: string | null = null;
	#reads = 0;
	#connection = 0;
	/** The newest host version a change announced while a read was under way. */
	#announced: string | null = null;
	#invalidated = false;

	constructor(device: string, deps: HostSessionListDeps) {
		this.#device = device;
		this.#deps = deps;
		this.#share = new SessionListShare(() => this.#read());
		this.#share.onChange = delta => {
			deps.broadcast(delta ? { device, list: delta } : { device });
			deps.listed?.(this.#ownRefs());
		};
	}

	/** Only a row explicitly advertised by this owner takes the catalog-open path. A layout may
	 * also restore an ordinary stock file before the host has published any rows. */
	#ownRefs(): string[] {
		const refs: string[] = [];
		for (const row of this.#share.held()?.sessions ?? [])
			if (row.ownerDeviceId === this.#device && typeof row.sessionRef === "string") refs.push(row.sessionRef);
		return refs;
	}

	listsRef(ref: string): boolean {
		return (
			this.#share.held()?.sessions.some(row => row.ownerDeviceId === this.#device && row.sessionRef === ref) === true
		);
	}

	/** The whole list with this computer's version of it: the copy, or the one read every asker here shares. */
	current(): Promise<VersionedSessionList> {
		return this.#share.current();
	}

	/**
	 * The host's `sessions.changed`: a change of the version the copy holds is applied here; anything else (no copy, a
	 * missed change, an older host's bare event) makes the next ask read the host's list, once for every window.
	 */
	hostChanged(data: unknown): void {
		const delta = DeltaEvent.safeParse(data);
		const held = this.#share.held();
		if (delta.success && held && this.#hostVersion === delta.data.base) {
			this.#hostVersion = delta.data.version;
			const change = delta.data as unknown as Pick<SessionListDelta, "set" | "remove">;
			this.#share.set({
				sessions: applySessionListDelta(held.sessions, { set: this.#own(change.set), remove: change.remove }),
				sources: delta.data.sources ?? held.sources,
			});
			return;
		}
		if (delta.success && this.#hostVersion === delta.data.version) return;
		// A read under way answers this change (the host answers after every event it sent before); checked when it lands.
		if (this.#reads > 0) {
			if (delta.success) this.#announced = delta.data.version;
			else this.#invalidated = true;
			return;
		}
		this.stale();
	}

	disconnected(): void {
		this.#connection++;
		this.#hostVersion = null;
		this.#announced = null;
		this.#share.stale();
	}

	/** The host's list may have changed unseen (the link came back, a change made through it): read it on the next ask. */
	stale(): void {
		this.#connection++;
		this.#share.stale();
		this.#deps.broadcast({ device: this.#device });
	}

	async #read(): Promise<SessionInfo[] | CatalogRead> {
		const connection = this.#connection;
		this.#reads++;
		try {
			let reply = await this.#deps.read({ scope: "global", versioned: true, page: { offset: 0 } });
			if (connection !== this.#connection) throw new Error("Session list connection changed");
			let versioned = VersionedReply.safeParse(reply);
			let pages: (typeof Row._output)[] = [];
			let resets = 0;
			while (versioned.success && versioned.data.next !== undefined) {
				const page = versioned.data;
				if (
					(page.offset ?? 0) !== pages.length ||
					page.next !== pages.length + page.sessions.length ||
					!page.sessions.length
				)
					throw new Error("Invalid session catalog page");
				pages.push(...page.sessions);
				reply = await this.#deps.read({
					scope: "global",
					versioned: true,
					page: { offset: pages.length, version: page.version },
				});
				if (connection !== this.#connection) throw new Error("Session list connection changed");
				versioned = VersionedReply.safeParse(reply);
				if (!versioned.success) throw new Error("Invalid session catalog page");
				if (versioned.data.version !== page.version) {
					if (versioned.data.offset !== 0 || ++resets > 2)
						throw new Error("Session catalog changed while reading");
					pages = [];
				} else if (versioned.data.offset !== pages.length) throw new Error("Invalid session catalog offset");
			}
			// The link delivers a read's answer and the change behind it in one drain: the change applied before this
			// continuation ran. An answer older than the version the copy holds would put back what that change removed.
			const held = this.#share.held();
			if (
				versioned.success &&
				held &&
				this.#hostVersion &&
				olderSessionListVersion(versioned.data.version, this.#hostVersion)
			)
				return held;
			// An older host answers the rows alone, in its own order.
			const rows = versioned.success ? [...pages, ...versioned.data.sessions] : z.array(Row).parse(reply);
			this.#hostVersion = versioned.success ? versioned.data.version : null;
			const own = this.#own(rows as unknown as SessionInfo[]).sort(compareSessionRows);
			return { sessions: own, sources: versioned.success ? versioned.data.sources : undefined };
		} finally {
			this.#reads--;
			const announced = this.#announced;
			this.#announced = null;
			// The host published a later version in the moment between taking this answer and sending it.
			const invalidated = this.#invalidated;
			this.#invalidated = false;
			if (
				connection === this.#connection &&
				(invalidated ||
					(announced &&
						announced !== this.#hostVersion &&
						(!this.#hostVersion || !olderSessionListVersion(announced, this.#hostVersion))))
			)
				queueMicrotask(() => this.stale());
		}
	}

	/** Rows as this computer lists them: tagged with the host they live on. */
	#own(rows: readonly SessionInfo[]): SessionInfo[] {
		return rows
			.filter(row => !row.ownerDeviceId || row.ownerDeviceId === this.#device)
			.map(row => ({ ...row, device: this.#device }));
	}
}
