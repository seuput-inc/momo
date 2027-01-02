import type { Bot, BotsState, Room } from "../../shared/bots";
import type { ItemSummary, ItemsV2Reply, ItemsV2Request, ListedBotsState } from "../../shared/items-v2";
import { KIND_LIMITS, snapshotNs, snapshots } from "../lib/snapshot-cache";
import { cachedItemsReply } from "./cached-items";

type Feed = ItemsV2Reply<Extract<ItemsV2Request, { action: "itemsFeed" }>>;
type Seed = Extract<Feed, { kind: "seed" }>;
type Summary = ItemSummary & { device?: string };
export type HostInfo = { device: string; name: string; online: boolean };
const key = "items.v2";
/** Open rows per base page of the launch cache. */
const PAGE_ROWS = 50;
/**
 * Row and count patches kept on one base before the open rows are written again as a new base. The panel cache keeps
 * its newest 64 entries for every host's feed and every other panel: more patches than this would evict the very pages
 * they patch (the next launch then painted the bots with none of their items), and a burst of changed rows is fewer
 * writes as pages of 50 than as an entry per row.
 */
const PATCH_LIMIT = 16;
export function cachedHosts(): HostInfo[] {
	const value = snapshots().read<HostInfo[]>("panel", snapshotNs(), `${key}:hosts`)?.value;
	return Array.isArray(value)
		? value.filter(h => h && typeof h.device === "string" && typeof h.name === "string")
		: [];
}
export const cacheHosts = (hosts: HostInfo[]) => snapshots().write("panel", snapshotNs(), `${key}:hosts`, hosts);

// Full seeds still arrive after a post or reconnect. Compare wire values without serializing long replies or
// card payloads twice. Stop sharing unusually deep card trees rather than recurse without a bound.
function equalWire(a: unknown, b: unknown, depth = 0): boolean {
	if (a === b) return true;
	if (
		!a ||
		!b ||
		depth >= 64 ||
		typeof a !== "object" ||
		typeof b !== "object" ||
		Array.isArray(a) !== Array.isArray(b)
	)
		return false;
	const keys = Object.keys(a);
	return (
		keys.length === Object.keys(b).length &&
		keys.every(k => Object.hasOwn(b, k) && equalWire(Reflect.get(a, k), Reflect.get(b, k), depth + 1))
	);
}

function shareRoom(old: Room | undefined, next: Room): Room {
	if (!old) return next;
	const byId = new Map(old.messages.map(post => [post.id, post]));
	const posts = next.messages.map(post => {
		const previous = byId.get(post.id);
		return previous && equalWire(previous, post) ? previous : post;
	});
	const messages =
		posts.length === old.messages.length && posts.every((post, i) => post === old.messages[i]) ? old.messages : posts;
	const room = {
		...next,
		messages,
		members: equalWire(old.members, next.members) ? old.members : next.members,
		...(next.roster && equalWire(old.roster, next.roster) && { roster: old.roster }),
	};
	return messages === old.messages && equalWire(old, room) ? old : room;
}

/** One source's open rows. The two positions address a row in its host list and in the flattened list. */
export class ItemFeed {
	readonly slots = new Map<string, number>();
	readonly globalSlots = new Map<string, number>();
	readonly byBot = new Map<string, { rows: Summary[]; slots: Map<number, number> }>();
	readonly revisions = new Map<string, number>();
	readonly linkRevisions = new Map<string, number>();
	rows: Summary[] = [];
	bots: Bot[] = [];
	rooms?: BotsState["rooms"];
	counts: Seed["counts"] = Object.create(null);
	version?: string;
	roomSeenDelta = false;
	ready = false;
	epoch?: string;
	private base?: string;
	/** The head `cacheSeed` last wrote (its bots, counts and page count), rewritten to keep it in the panel cache. */
	private head?: object;
	/** The patch keys written on `base` since its pages were. */
	private readonly patches = new Set<string>();

	constructor(readonly device: string | null) {}

	/** A room post also brings a full seed. Keep unchanged bot and open item lists across archive updates. */
	seed(seed: Seed, revision: number, persist: boolean) {
		const { device } = this;
		const epoch = seed.version.replace(/\.\d+$/, "");
		const previous = new Map(this.bots.map(bot => [bot.id, bot]));
		const bots = seed.bots.map(bot => {
			const next = device ? { ...bot, device } : bot;
			const old = previous.get(bot.id);
			return old && equalWire(old, next) ? old : next;
		});
		const rows = device ? seed.open.map(row => ({ ...row, device })) : [...seed.open];
		const sameLists =
			this.version !== undefined &&
			this.epoch === epoch &&
			bots.length === this.bots.length &&
			bots.every((bot, i) => bot === this.bots[i]) &&
			equalWire(this.rows, rows);
		this.version = seed.version;
		this.epoch = epoch;
		this.base = seed.version;
		this.roomSeenDelta = persist && seed.roomSeenDelta === true;
		const rooms = new Map(this.rooms?.map(room => [room.id, room]));
		this.rooms = seed.rooms?.map(room => shareRoom(rooms.get(room.id), device ? { ...room, device } : room));
		if (!sameLists) {
			this.bots = bots;
			this.rows = rows;
			this.indexRows();
		}
		// Legacy feeds advance archiveRevision on every post. Archive and link readers still need that change.
		if (!sameLists || !equalWire(this.counts, seed.counts)) {
			this.counts = Object.assign(Object.create(null), seed.counts);
			this.revisions.clear();
			this.linkRevisions.clear();
			for (const bot of this.bots) {
				this.revisions.set(bot.id, revision);
				this.linkRevisions.set(bot.id, revision);
			}
		}
		if (persist) this.cacheSeed(seed);
		return { sameLists };
	}

	// Paint the last seed with its latest row replacements. Never negotiate a delta from an evictable cache.
	restore(revision: number) {
		const ns = snapshotNs(this.device);
		const saved = snapshots().read<Omit<Seed, "open"> & { pages: number }>("panel", ns, key)?.value;
		if (!saved || !Number.isSafeInteger(saved.pages) || saved.pages < 0 || saved.pages >= KIND_LIMITS.panel) return;
		try {
			const { pages, ...head } = saved;
			const open: ItemSummary[] = [];
			for (let i = 0; i < pages; i++) {
				const rows = snapshots().read<ItemSummary[]>("panel", ns, `${key}:base:${head.version}:${i}`)?.value;
				if (!rows) continue;
				for (const row of rows) {
					const patch = snapshots().read<ItemSummary>("panel", ns, `${key}:${head.version}:${row.id}`)?.value;
					open.push(
						patch && patch.id === row.id && patch.bot === row.bot && patch.version >= row.version ? patch : row,
					);
				}
			}
			for (const bot of head.bots) {
				const count = snapshots().read<Seed["counts"][string]>(
					"panel",
					ns,
					`${key}:count:${head.version}:${bot.id}`,
				)?.value;
				if (count) head.counts[bot.id] = count;
			}
			const seed = cachedItemsReply({ protocol: 2, action: "itemsFeed" }, { ...head, open });
			if (seed?.kind !== "seed") return;
			this.seed(seed, revision, false);
			this.version = undefined;
		} catch {
			// A damaged first-frame cache is not an authoritative empty feed.
		}
	}

	/**
	 * The launch cache's copy of the open rows: written as one batch with whatever else is queued, in an idle moment or
	 * before the page goes (`writeSoon`), never on the push that changed them. The head goes last, the newest entry.
	 */
	private cacheSeed({ open, ...head }: Seed) {
		const ns = snapshotNs(this.device);
		const pages = Math.min(KIND_LIMITS.panel - 1, Math.ceil(open.length / PAGE_ROWS));
		const cache = snapshots();
		for (let i = 0; i < pages; i++)
			cache.writeSoon(
				"panel",
				ns,
				`${key}:base:${head.version}:${i}`,
				open.slice(i * PAGE_ROWS, (i + 1) * PAGE_ROWS),
			);
		this.head = { ...head, pages };
		this.patches.clear();
		cache.writeSoon("panel", ns, key, this.head);
	}

	private indexRows() {
		this.slots.clear();
		this.byBot.clear();
		this.rows.forEach((row, i) => {
			this.slots.set(row.id, i);
			let group = this.byBot.get(row.bot);
			if (!group) {
				group = { rows: [], slots: new Map() };
				this.byBot.set(row.bot, group);
			}
			group.slots.set(row.number, group.rows.length);
			group.rows.push(row);
		});
	}

	delta(delta: Extract<Feed, { kind: "delta" }>, state: ListedBotsState, revision: number) {
		if (delta.base !== this.version) throw new Error("Item feed base mismatch");
		this.version = delta.version;
		let structure = false,
			facts = false,
			inbox = false;
		/** Row and count patches on `base`, written together after the push unless the rows are written again. */
		const patches = new Map<string, unknown>();
		for (const id of delta.remove) {
			const slot = this.slots.get(id);
			if (slot === undefined) continue;
			const bot = this.rows[slot].bot;
			this.revisions.set(bot, revision);
			this.linkRevisions.set(bot, revision);
			this.slots.delete(id);
			structure = true;
		}
		if (structure) {
			this.rows = this.rows.filter(row => this.slots.has(row.id));
			this.indexRows();
		}
		for (const update of delta.set) {
			const row = this.device ? { ...update, device: this.device } : update;
			const slot = this.slots.get(row.id);
			this.revisions.set(row.bot, revision);
			if (slot === undefined) {
				this.slots.set(row.id, this.rows.length);
				this.rows.push(row);
				this.linkRevisions.set(row.bot, revision);
				structure = true;
				continue;
			}
			const old = this.rows[slot];
			if (
				old.session !== row.session ||
				old.title !== row.title ||
				old.status !== row.status ||
				old.sessionLinks.length !== row.sessionLinks.length ||
				old.sessionLinks.some((s, i) => s !== row.sessionLinks[i])
			)
				this.linkRevisions.set(row.bot, revision);
			facts ||=
				old.title !== row.title ||
				old.status !== row.status ||
				old.stale !== row.stale ||
				old.live !== row.live ||
				old.workerDone !== row.workerDone ||
				old.stage !== row.stage ||
				old.landing !== row.landing ||
				old.activeWorkers !== row.activeWorkers ||
				old.workerPresence !== row.workerPresence ||
				old.startup !== row.startup ||
				old.reviewPassed !== row.reviewPassed ||
				old.snoozedUntil !== row.snoozedUntil ||
				old.closedAt !== row.closedAt ||
				old.question?.id !== row.question?.id ||
				old.question?.text !== row.question?.text;
			inbox ||=
				old.askedAt !== row.askedAt ||
				(old.question?.id === undefined &&
					row.question?.id === undefined &&
					(old.question !== undefined || row.question !== undefined) &&
					JSON.stringify(old.question) !== JSON.stringify(row.question));
			this.rows[slot] = row;
			const group = this.byBot.get(row.bot);
			const groupSlot = group?.slots.get(row.number);
			if (group && groupSlot !== undefined) group.rows[groupSlot] = row;
			const global = this.globalSlots.get(row.id);
			if (global !== undefined) state.items[global] = row;
			if (!structure) patches.set(`${key}:${this.base}:${row.id}`, update);
		}
		if (structure) this.indexRows();
		let drift = false;
		for (const [bot, next] of Object.entries(delta.counts)) {
			if ((this.byBot.get(bot)?.rows.length ?? 0) !== next.openCount) drift = true;
			const prev = this.counts[bot];
			if (
				prev &&
				prev.archiveRevision === next.archiveRevision &&
				prev.openCount === next.openCount &&
				prev.closedTotal === next.closedTotal
			)
				continue;
			this.counts[bot] = next;
			this.revisions.set(bot, revision);
			this.linkRevisions.set(bot, revision);
			if (!structure) patches.set(`${key}:count:${this.base}:${bot}`, next);
		}
		if (drift) {
			// The local open-row map disagrees with the host's authoritative open count: clear the version so the
			// caller (and any retry after a failed recovery) fetches a full seed instead of persisting drifted rows.
			this.version = undefined;
			return { structure, facts, inbox, drift: true };
		}
		if (delta.roomSeen?.length) {
			const seen = new Map(delta.roomSeen.map(mark => [mark.id, mark.seq]));
			this.rooms = this.rooms?.map(room => {
				const seq = seen.get(room.id);
				return seq !== undefined && seq > (room.ownerSeen ?? 0) ? { ...room, ownerSeen: seq } : room;
			});
			if (this.head) this.head = { ...this.head, rooms: this.rooms };
		}
		let added = 0;
		for (const patch of patches.keys()) if (!this.patches.has(patch)) added += 1;
		if (structure || this.patches.size + added > PATCH_LIMIT) {
			const open = this.rows.map(({ device: _device, ...summary }) => summary);
			this.cacheSeed({
				protocol: 2,
				kind: "seed",
				version: this.version,
				open,
				counts: this.counts,
				bots: this.bots,
				rooms: this.rooms,
			});
			this.base = this.version;
		} else if ((patches.size > 0 || delta.roomSeen?.length) && this.head) {
			const ns = snapshotNs(this.device);
			const cache = snapshots();
			for (const [patch, value] of patches) {
				cache.writeSoon("panel", ns, patch, value);
				this.patches.add(patch);
			}
			// The panel cache drops its oldest entries first, and row patches are written far more often than the head
			// (#139): rewrite the head after them, or the next launch paints this host's items without its bots.
			cache.writeSoon("panel", ns, key, this.head);
		}
		return { structure, facts, inbox, drift: false };
	}
}
