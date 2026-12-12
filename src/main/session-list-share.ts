/**
 * Main's port of the core's sessionList hub instance. The hub publishes the numbered copy and admits host changes.
 * Readers share one asynchronous scan. The last publication stays here for synchronous held() reads, object identity
 * across readers and re-seeding an instance on a replacement core.
 */
import { randomUUID } from "node:crypto";
import type { SessionInfo } from "../shared/ipc-types";
import type { CatalogRead, SessionListDelta, VersionedSessionList } from "../shared/session-list-delta";
import { type HubInstanceHandler, type HubItem, hub } from "./core/hub";

/** The paired link supplies its own version (null for a legacy host). Local scans have no host version. */
export type SharedListRead = SessionInfo[] | (CatalogRead & { hostVersion?: string | null });

interface Checkpoint {
	generation: number;
	fresh: number;
}

interface Publication {
	rows: (number | SessionInfo)[];
	version: string;
	base: string | null;
	set: number[];
	remove: string[];
	sources?: CatalogRead["sources"];
}

// Instances follow the lifetimes of session indexes and paired links. The hub must not retain a removed host.
const retired = new FinalizationRegistry<number>(id => hub().close(id));

function handler(item: (item: HubItem) => void, lost: () => void): HubInstanceHandler {
	// Weak callbacks close over the share. The share holds the strong references for as long as its owner needs it.
	const receive = new WeakRef(item);
	const forget = new WeakRef(lost);
	return {
		item: frame => receive.deref()?.(frame),
		ask: name => {
			throw new Error(`sessionList has no question ${name}`);
		},
		lost: () => forget.deref()?.(),
	};
}

/** Date.parse is the page's order even for an older host that supplied a non-ISO modified date. */
function hostDates(rows: readonly SessionInfo[]): number[] {
	return rows.map(row => Date.parse(row.modified) || 0);
}

export class SessionListShare {
	readonly #read: () => Promise<SharedListRead>;
	readonly #hostGap?: () => void;
	readonly #epoch = randomUUID().slice(0, 8);
	#id: number | null = null;
	#copy: VersionedSessionList | null = null;
	#checkpoint: Checkpoint | null = null;
	#reading: Promise<void> | null = null;
	#awaitingScan = false;
	#page: string | undefined;

	onChange: ((delta: SessionListDelta | null) => void) | null = null;
	onPublication?: (list: VersionedSessionList) => void;

	constructor(read: () => Promise<SharedListRead>, hostGap?: () => void) {
		this.#read = read;
		this.#hostGap = hostGap;
	}

	readonly #lost = () => {
		retired.unregister(this);
		this.#id = null;
		// A replacement core must repopulate its searchable paths and live
		// holders before a page may reuse this mirror's numbered rows.
		if (this.#page && this.#checkpoint) this.#checkpoint.generation++;
	};

	readonly #receive = (item: HubItem) => {
		this.#checkpoint = item.checkpoint as Checkpoint;
		const publication = item.publication as Publication | undefined;
		if (item.gap) this.#hostGap?.();
		if (!publication) return;
		const prior = this.#copy?.sessions ?? [];
		const sessions = publication.rows.map(row => (typeof row === "number" ? (prior[row] as SessionInfo) : row));
		const { base, version, sources } = publication;
		this.#copy = { version, sessions, ...(sources && { sources }) };
		this.onPublication?.(this.#copy);
		if (base !== null)
			this.onChange?.({
				base,
				version,
				set: publication.set.map(index => sessions[index] as SessionInfo),
				remove: publication.remove,
				...(sources && { sources }),
			});
	};

	readonly #open = (): number => {
		if (this.#id !== null) return this.#id;
		const id = hub().nextId();
		this.#id = id;
		retired.register(this, id, this);
		try {
			hub().open(
				id,
				"sessionList",
				{
					epoch: this.#epoch,
					page: this.#page,
					checkpoint: this.#checkpoint,
					copy: this.#copy,
					dates: this.#hostGap && this.#copy ? hostDates(this.#copy.sessions) : undefined,
				},
				handler(this.#receive, this.#lost),
			);
		} catch (error) {
			this.#lost();
			throw error;
		}
		return id;
	};

	/** Give native page reads the same hub copy and generation as this client. */
	expose(page: string | undefined): void {
		if (this.#page === page && this.#id !== null) return;
		this.#page = page;
		if (this.#id === null && !page) return;
		hub().callOnce(this.#open, "expose", page ?? null);
	}

	/** A scan begun before an ask's generation cannot answer that ask. */
	async current(): Promise<VersionedSessionList> {
		const wanted = this.#checkpoint?.generation ?? 0;
		while (!this.#copy || (this.#checkpoint?.fresh ?? -1) < wanted) {
			let reading = this.#reading;
			if (!reading) {
				const read = Promise.withResolvers<void>();
				reading = read.promise;
				this.#reading = reading;
				this.#awaitingScan = true;
				void this.#readOnce(this.#checkpoint?.generation ?? 0).then(read.resolve, read.reject);
			}
			await reading;
		}
		return this.#copy;
	}

	stale(disconnected = false): void {
		hub().callOnce(this.#open, "stale", { disconnected, notify: !disconnected && !!this.#hostGap });
	}

	changed(): void {
		this.stale();
		if (!this.#copy) this.onChange?.(null);
		else
			void this.current().catch(() => {
				/* The next ask retries the scan. */
			});
	}

	/** An out-of-band replacement inherits the freshness of the copy it replaces. */
	set(answer: SessionInfo[] | CatalogRead): void {
		this.#publish(answer);
	}

	held(): VersionedSessionList | null {
		return this.#copy;
	}

	hostChanged(delta: SessionListDelta | null): void {
		hub().callOnce(this.#open, "hostChanged", {
			delta,
			dates: delta && hostDates(delta.set),
			reading: this.#awaitingScan,
		});
	}

	async #readOnce(generation: number): Promise<void> {
		let stale = false;
		try {
			let answer: SharedListRead;
			try {
				answer = await this.#read();
			} catch (error) {
				this.#awaitingScan = false;
				if (this.#hostGap) stale = hub().callOnce<boolean>(this.#open, "readFailed", { generation });
				throw error;
			}
			this.#awaitingScan = false;
			stale = this.#publish(answer, generation);
		} finally {
			this.#reading = null;
			if (stale) queueMicrotask(() => this.stale());
		}
	}

	#publish(answer: SharedListRead, generation?: number): boolean {
		const catalog = Array.isArray(answer) ? { sessions: answer } : answer;
		return hub().callOnce(this.#open, "publish", {
			...catalog,
			generation,
			host: !!this.#hostGap,
			dates: this.#hostGap && hostDates(catalog.sessions),
		});
	}
}
