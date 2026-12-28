/** The home repo page's state: typed text is never lost to a save, another device or a change of repository. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
	HomeChanged,
	HomeManageResult,
	HomeNode,
	HomePipeline,
	HomeRead,
	HomeRefusal,
	HomeSave,
	HomeSaveResult,
	HomeSnapshot,
} from "../../shared/home-repo";
import { flushTimeout } from "../test-support/clock";
import { homeBlocked, homeError, useHomeRepoStore } from "./home-repo";

const files = new Map<string, string>();
let snapshot: HomeSnapshot | null;
let pendingRepository: string | undefined;
let listeners: ((event: HomeChanged) => void)[];
let saves: HomeSave[];
let beforeSave: ((request: HomeSave) => void) | null;
const reads = vi.fn();
const store = useHomeRepoStore.getState;
const blobOf = (text: string) => `blob:${text}`;
const settled = () => flushTimeout();
const conflict = {
	path: "index.md",
	base: "base\ntwo\nthree\n",
	local: "one\ntwo\nthree\n",
	remote: "theirs\ntwo\nthree\n",
	remoteHead: "theirs",
};

const node = (path: string): HomeNode => ({
	path,
	title: path,
	blob: blobOf(files.get(path) ?? ""),
	status: "active",
	pinned: false,
	tags: [],
	appliesTo: [],
});
/** A local save, an edit outside the app or a new index: the service raises the generation and leaves the head. */
const bump = (): HomeSnapshot => {
	if (!snapshot) throw new Error("not_connected");
	snapshot = { ...snapshot, generation: snapshot.generation + 1 };
	return snapshot;
};
/** The next document reads wait here, each with the text it found when it was asked. */
let heldReads: (() => void)[] | null;

const api = {
	read: async (request: HomeRead) => {
		reads(request.op);
		switch (request.op) {
			case "status":
				return {
					op: "status",
					snapshot,
					pendingRepository,
					repository: snapshot && { id: "1", repository: "example/home", branch: "main", private: true },
				};
			case "tree":
				return { op: "tree", documents: [...files.keys()].map(node), truncated: false };
			case "document": {
				const markdown = files.get(request.path);
				if (heldReads) await new Promise<void>(resolve => heldReads?.push(resolve));
				if (markdown === undefined) throw new Error("invalid_path");
				return { op: "document", path: request.path, blob: blobOf(markdown), markdown };
			}
			default:
				throw new Error("invalid_path");
		}
	},
	save: async (request: HomeSave): Promise<HomeSaveResult> => {
		saves.push(request);
		beforeSave?.(request);
		const from = request.renameFrom ?? request.path;
		const current = files.get(from);
		if ((current === undefined ? null : blobOf(current)) !== request.expectedBlob)
			throw new Error("homeRepo.save: revision_conflict");
		if (request.renameFrom) files.delete(request.renameFrom);
		files.set(request.path, request.markdown);
		return { snapshot: bump(), blob: blobOf(request.markdown) };
	},
	manage: async (): Promise<HomeManageResult> => {
		snapshot = null;
		return { snapshot: null };
	},
	onChanged: (listener: (event: HomeChanged) => void) => {
		listeners.push(listener);
		return () => {
			listeners = listeners.filter(item => item !== listener);
		};
	},
};
const emit = (event: HomeChanged) => {
	for (const listener of listeners) listener(event);
};

beforeEach(async () => {
	const kept = new Map<string, string>();
	vi.stubGlobal("localStorage", {
		getItem: (key: string) => kept.get(key) ?? null,
		setItem: (key: string, value: string) => void kept.set(key, value),
	});
	vi.stubGlobal("window", { omp: { homeRepo: api } });
	files.clear();
	files.set("index.md", "one\ntwo\nthree\n");
	files.set("b.md", "b\n");
	snapshot = {
		binding: "home",
		generation: 1,
		head: "head-1",
		sync: "clean",
		pendingProposals: 0,
		indexReady: true,
	};
	listeners = [];
	pendingRepository = undefined;
	saves = [];
	beforeSave = null;
	heldReads = null;
	reads.mockClear();
	store().reset();
	await store().refresh();
	await settled();
	store().open("index.md");
	await settled();
});
afterEach(() => {
	store().reset();
	vi.unstubAllGlobals();
});

it("reads the contract's code out of an error message", () => {
	expect(homeError(new Error("Error invoking: secret_detected"))).toBe("secret_detected");
	expect(homeError(new Error("not_connectedness"))).toBeNull();
});

describe("firewall diagnostics", () => {
	const refusal: HomeRefusal = {
		error: "secret_detected",
		blocked: { total: 1, files: [{ path: "index.md", reason: "secret" }] },
	};

	it("keeps connect details out of the error message and away from other bindings", async () => {
		await store().manage({ op: "disconnect" });
		vi.spyOn(api, "manage").mockResolvedValueOnce(refusal);
		const error = await store()
			.manage({ op: "connect", repository: "example/home" })
			.catch(e => e);
		expect(error).toBeInstanceOf(Error);
		expect(error.message).toBe("secret_detected");
		expect(homeBlocked(error)).toEqual(refusal.blocked);
		expect(homeBlocked(new Error(JSON.stringify(refusal)))).toBeNull();
		expect(store().blocked).toBeNull();
	});

	it("keeps refusals of a replacement separate from the open repository", async () => {
		const manage = vi.spyOn(api, "manage");
		for (const op of ["connect", "organize"] as const) {
			manage.mockResolvedValueOnce(refusal);
			const request = { op, repository: "example/notes" };
			await expect(store().manage(request)).rejects.toThrow(refusal.error);
			expect(manage).toHaveBeenLastCalledWith(request);
			expect(store()).toMatchObject({ snapshot, blocked: null, phase: "connected" });
		}
	});

	it("retains a failed draft across background sync and clears its notice on retry or discard", async () => {
		const save = vi.spyOn(api, "save");
		for (const retry of [true, false]) {
			save.mockResolvedValueOnce(refusal);
			store().edit("index.md", "private draft");
			expect(await store().save("index.md")).toBe(false);
			expect(homeError(store().saveFailure?.error)).toBe(refusal.error);
			emit(bump());
			await settled();
			expect(store().blocked).toEqual(refusal.blocked);
			expect(store().drafts["index.md"]?.text).toBe("private draft");
			if (retry) {
				store().edit("index.md", "corrected");
				expect(await store().save("index.md")).toBe(true);
			} else store().discard("index.md");
			expect(store().blocked).toBeNull();
		}
	});

	it("adopts the sync refusal from a reply, re-reads on a path-free push and drops it on recovery", async () => {
		vi.spyOn(api, "manage").mockResolvedValueOnce(refusal);
		await expect(store().manage({ op: "sync" })).rejects.toThrow(refusal.error);
		expect(store().blocked).toEqual(refusal.blocked);
		emit(bump());
		expect(store().blocked).toBeNull();
		const event = { ...bump(), sync: "blocked" as const, error: refusal.error };
		snapshot = { ...event, blocked: refusal.blocked };
		reads.mockClear();
		emit(event);
		await settled();
		expect(reads).toHaveBeenCalledWith("status");
		expect(store().blocked).toEqual(refusal.blocked);
		await store().manage({ op: "disconnect" });
		expect(store().blocked).toBeNull();
	});

	it("clears a rejected create after correcting the filename and a draft on undo", async () => {
		const save = vi.spyOn(api, "save").mockResolvedValueOnce(refusal);
		await expect(store().create("bad.txt", "notes")).rejects.toThrow(refusal.error);
		expect(store().blocked).toEqual(refusal.blocked);
		await store().create("new.md", "notes");
		expect(store().blocked).toBeNull();
		save.mockResolvedValueOnce(refusal);
		store().edit("new.md", "private draft");
		expect(await store().save("new.md")).toBe(false);
		expect(store().blocked).toEqual(refusal.blocked);
		store().edit("new.md", "notes");
		expect(store()).toMatchObject({ blocked: null, saveFailure: null, drafts: {} });
	});

	it("ignores a late refusal when a different repository has taken over", async () => {
		const pending = Promise.withResolvers<HomeSaveResult>();
		vi.spyOn(api, "save").mockReturnValueOnce(pending.promise);
		store().edit("index.md", "private draft");
		const saving = store().save("index.md");
		snapshot = { ...bump(), binding: "other" };
		await store().refresh();
		pending.resolve(refusal);
		expect(await saving).toBe(false);
		expect(store()).toMatchObject({ blocked: null, saveFailure: null });
	});
});

describe("saving", () => {
	it("writes over the version it was typed on and then holds no draft", async () => {
		store().edit("index.md", "changed\n");
		expect(await store().save("index.md")).toBe(true);
		expect(saves).toMatchObject([{ path: "index.md", expectedBlob: blobOf("one\ntwo\nthree\n") }]);
		expect(store().drafts).toEqual({});
		expect(store().documents["index.md"]?.markdown).toBe("changed\n");
	});

	it("keeps words typed while a save is on its way, over the saved text", async () => {
		store().setEditing(true);
		store().edit("index.md", "first\n");
		beforeSave = () => store().edit("index.md", "first and more\n");
		await store().save("index.md");
		expect(store().drafts["index.md"]).toMatchObject({ text: "first and more\n", base: { markdown: "first\n" } });
		beforeSave = null;
		await store().save("index.md");
		expect(files.get("index.md")).toBe("first and more\n");
	});

	it("joins another device's change to other lines without asking", async () => {
		store().edit("index.md", "ONE\ntwo\nthree\n");
		files.set("index.md", "one\ntwo\nTHREE\n");
		expect(await store().save("index.md")).toBe(true);
		expect(files.get("index.md")).toBe("ONE\ntwo\nTHREE\n");
		expect(store().clash).toBeNull();
	});

	it("asks when both changed one line, keeps the draft, and saves the choice over the newer text", async () => {
		store().edit("index.md", "mine\ntwo\nthree\n");
		files.set("index.md", "theirs\ntwo\nthree\n");
		expect(await store().save("index.md")).toBe(false);
		expect(store().clash?.path).toBe("index.md");
		expect(store().drafts["index.md"]?.text).toBe("mine\ntwo\nthree\n");
		expect(files.get("index.md")).toBe("theirs\ntwo\nthree\n");
		await store().resolveClash("both\ntwo\nthree\n");
		expect(files.get("index.md")).toBe("both\ntwo\nthree\n");
		expect(store().clash).toBeNull();
	});

	it("keeps the draft when the service refuses it", async () => {
		store().edit("index.md", "token\n");
		beforeSave = () => {
			throw new Error("secret_detected");
		};
		expect(await store().save("index.md")).toBe(false);
		expect(homeError(store().saveFailure?.error)).toBe("secret_detected");
		expect(store().drafts["index.md"]?.text).toBe("token\n");
	});

	it("saves what was typed when another document is opened", async () => {
		store().edit("index.md", "left\n");
		store().open("b.md");
		await settled();
		expect(files.get("index.md")).toBe("left\n");
	});

	it("moves the favourite, the history and the place on screen with a rename", async () => {
		store().toggleFavourite("index.md");
		await store().rename("index.md", "start.md");
		expect(files.has("index.md")).toBe(false);
		expect(store()).toMatchObject({ path: "start.md", marks: { favourites: ["start.md"] } });
	});
});

describe("saving while other things happen", () => {
	/** Answers the held document reads and holds no more. */
	const release = async () => {
		const held = heldReads ?? [];
		heldReads = null;
		for (const answer of held) answer();
		await settled();
	};

	it("keeps words typed while another device's version is read, and joins them", async () => {
		store().setEditing(true);
		store().edit("index.md", "ONE\ntwo\nthree\n");
		files.set("index.md", "one\ntwo\nTHREE\n");
		heldReads = [];
		const saving = store().save("index.md");
		await settled();
		store().edit("index.md", "ONE and more\ntwo\nthree\n");
		await release();
		expect(await saving).toBe(true);
		expect(files.get("index.md")).toBe("ONE and more\ntwo\nTHREE\n");
		expect(store().drafts).toEqual({});
	});

	it("asks about the words typed meanwhile when they clash", async () => {
		store().setEditing(true);
		store().edit("index.md", "ONE\ntwo\nthree\n");
		files.set("index.md", "one\ntwo\nTHREE\n");
		heldReads = [];
		const saving = store().save("index.md");
		await settled();
		store().edit("index.md", "ONE\ntwo\nthree, mine\n");
		await release();
		expect(await saving).toBe(false);
		expect(store().clash?.parts).toContainEqual(
			expect.objectContaining({ local: "three, mine\n", remote: "THREE\n" }),
		);
		expect(store().drafts["index.md"]?.text).toBe("ONE\ntwo\nthree, mine\n");
	});

	it("does not bring back words discarded, or typed back, while the other version is read", async () => {
		for (const undo of [() => store().discard("index.md"), () => store().edit("index.md", "one\ntwo\nthree\n")]) {
			files.set("index.md", "one\ntwo\nthree\n");
			await store().refresh();
			store().open("index.md");
			await settled();
			store().setEditing(true);
			store().edit("index.md", "ONE\ntwo\nthree\n");
			files.set("index.md", "one\ntwo\nTHREE\n");
			heldReads = [];
			const saving = store().save("index.md");
			await settled();
			undo();
			await release();
			expect(await saving).toBe(true);
			expect(files.get("index.md")).toBe("one\ntwo\nTHREE\n");
			expect(store()).toMatchObject({ drafts: {}, documents: { "index.md": { markdown: "one\ntwo\nTHREE\n" } } });
		}
	});

	it("keeps an edit back to the old text that was made during its save", async () => {
		store().setEditing(true);
		store().edit("index.md", "changed\n");
		beforeSave = () => {
			beforeSave = null;
			store().edit("index.md", "one\ntwo\nthree\n");
		};
		await store().save("index.md");
		expect(store().drafts["index.md"]).toMatchObject({ text: "one\ntwo\nthree\n", base: { markdown: "changed\n" } });
		await store().save("index.md");
		expect(files.get("index.md")).toBe("one\ntwo\nthree\n");
	});

	it("stops joining after three tries and keeps the words", async () => {
		store().setEditing(true);
		store().edit("index.md", "ONE\ntwo\nthree\n");
		let version = 0;
		beforeSave = () => void files.set("index.md", `one\ntwo\nthree ${++version}\n`);
		expect(await store().save("index.md")).toBe(false);
		expect(saves).toHaveLength(4);
		expect(homeError(store().saveFailure?.error)).toBe("revision_conflict");
		expect(store()).toMatchObject({ saving: {}, drafts: { "index.md": { text: "ONE\ntwo\nthree 3\n" } } });
		beforeSave = null;
		expect(await store().save("index.md")).toBe(true);
		expect(files.get("index.md")).toBe("ONE\ntwo\nthree 4\n");
	});

	it("drops a read that a save has overtaken", async () => {
		heldReads = [];
		store().open("index.md");
		await settled();
		store().edit("index.md", "saved\n");
		await store().save("index.md");
		await release();
		expect(store().documents["index.md"]?.markdown).toBe("saved\n");
	});

	it("takes the newest of two reads, whichever answers last, and no failure of the older one", async () => {
		heldReads = [];
		files.delete("index.md");
		store().open("index.md");
		await settled();
		files.set("index.md", "second\n");
		store().open("index.md");
		await settled();
		const [older, newer] = heldReads;
		heldReads = null;
		newer?.();
		await settled();
		older?.();
		await settled();
		expect(store()).toMatchObject({
			documentFailure: null,
			documents: { "index.md": { markdown: "second\n" } },
		});
	});

	it("reads a change again when its notice overtook the save's answer", async () => {
		store().edit("index.md", "mine\n");
		const { save } = api;
		vi.spyOn(api, "save").mockImplementationOnce(async request => {
			const answer = await save(request);
			files.set("index.md", "edited outside\n");
			emit(bump());
			await settled();
			return answer;
		});
		await store().save("index.md");
		await settled();
		expect(store().documents["index.md"]?.markdown).toBe("edited outside\n");
	});

	it("moves words typed during a rename to the new name", async () => {
		beforeSave = () => store().edit("index.md", "typed meanwhile\n");
		await store().rename("index.md", "start.md");
		expect(store().drafts).toMatchObject({ "start.md": { text: "typed meanwhile\n", base: { path: "start.md" } } });
		expect(store().drafts["index.md"]).toBeUndefined();
	});

	it("keeps words typed while an inbox resolution is saving without undoing the choice", async () => {
		const { path, remote } = conflict;
		store().setEditing(true);
		store().edit(path, "mine\ntwo\nthree\n");
		beforeSave = () => store().edit(path, "mine\ntwo\nmore\n");
		await store().resolveConflict(conflict, remote);
		expect(store().drafts[path]).toMatchObject({ text: "theirs\ntwo\nmore\n", base: { markdown: remote } });
		beforeSave = null;
		expect(await store().save(path)).toBe(true);
		expect(files.get(path)).toBe("theirs\ntwo\nmore\n");
		expect(store().drafts).toEqual({});
	});

	it("asks again when typing during the inbox read changes the chosen line", async () => {
		const { path, remote } = conflict;
		heldReads = [];
		const resolving = store().resolveConflict(conflict, remote);
		store().edit(path, "new words\ntwo\nthree\n");
		expect(await store().save(path)).toBe(false);
		await release();
		await resolving;
		expect(store().clash?.parts).toContainEqual(
			expect.objectContaining({ local: "new words\n", remote: "theirs\n" }),
		);
		expect(files.get(path)).toBe(remote);
		expect(await store().resolveClash("both\ntwo\nthree\n")).toBe(true);
		expect(store()).toMatchObject({ drafts: {}, clash: null, saving: {} });
	});

	it("never submits an inbox resolution after changing repositories during its read", async () => {
		heldReads = [];
		const resolving = store().resolveConflict(conflict, conflict.local);
		snapshot = { ...bump(), binding: "another" };
		await store().refresh();
		await Promise.all([expect(resolving).rejects.toThrow("revision_conflict"), release()]);
		expect(saves).toHaveLength(0);
		expect(store()).toMatchObject({ snapshot: { binding: "another" }, saving: {} });
	});

	it("does not resolve over an outside edit or deletion missing from the inbox", async () => {
		const { path, remote } = conflict;
		files.set(path, "outside");
		await expect(store().resolveConflict(conflict, remote)).rejects.toThrow("revision_conflict");
		expect(files.get(path)).toBe("outside");
		files.delete(path);
		await expect(store().resolveConflict(conflict, remote)).rejects.toThrow("revision_conflict");
		expect(saves).toEqual([]);
		await store().resolveConflict({ ...conflict, local: null }, remote);
		expect(saves).toMatchObject([{ binding: "home", expectedBlob: null, markdown: remote }]);
	});

	it("checks the competing file for an interrupted save and never treats a failed read as a deletion", async () => {
		const interrupted = { ...conflict, workingTree: true } as const;
		files.set(conflict.path, conflict.remote);
		vi.spyOn(api, "read").mockRejectedValueOnce(new Error("offline"));
		await expect(store().resolveConflict(interrupted, conflict.local)).rejects.toThrow("offline");
		expect(store().saving).toEqual({});
		expect(saves).toEqual([]);
		await store().resolveConflict(interrupted, conflict.local);
		expect(saves).toMatchObject([{ expectedBlob: blobOf(conflict.remote), markdown: conflict.local }]);
	});

	it("leaves nothing of a save in the repository that was opened meanwhile", async () => {
		beforeSave = () => {
			beforeSave = null;
			store().reset();
		};
		await store().create("new.md", "# New\n");
		expect(store()).toMatchObject({ phase: "unknown", snapshot: null, documents: {}, path: null });
	});
});

it("settles a conflict with GitHub and leaves no older draft, clash or failure behind", async () => {
	store().setEditing(true);
	store().edit("index.md", "typed\n");
	beforeSave = request => {
		if (!request.remoteHead) throw new Error("revision_conflict");
	};
	expect(await store().save("index.md")).toBe(false);
	expect(store().saveFailure?.path).toBe("index.md");
	await store().resolveConflict(conflict, "typed and theirs\n");
	expect(saves.at(-1)).toMatchObject({ remoteHead: "theirs", expectedBlob: blobOf("one\ntwo\nthree\n") });
	expect(store()).toMatchObject({
		drafts: {},
		clash: null,
		saveFailure: null,
		documents: { "index.md": { markdown: "typed and theirs\n" } },
	});
	beforeSave = null;
	store().saveAll();
	await settled();
	expect(files.get("index.md")).toBe("typed and theirs\n");
});

describe("changes from elsewhere", () => {
	it("reads a paired choice from local status and clears it on connection or disconnect", async () => {
		const local = bump();
		snapshot = null;
		pendingRepository = "example/home";
		reads.mockClear();
		emit({ bindingChanged: true, ownerDevice: "another" });
		expect(reads).not.toHaveBeenCalled();
		emit({ bindingChanged: true });
		await settled();
		expect(store()).toMatchObject({ phase: "disconnected", pendingRepository, snapshot: null });

		pendingRepository = undefined;
		snapshot = local;
		emit({ bindingChanged: true });
		await settled();
		expect(store()).toMatchObject({ phase: "connected", pendingRepository: null, snapshot: local });
		expect(store().documents["index.md"]?.markdown).toBe(files.get("index.md"));
		snapshot = null;
		emit({ bindingChanged: true });
		await settled();
		expect(store()).toMatchObject({ phase: "disconnected", pendingRepository: null, documents: {} });
	});

	it("keeps drafts on the original binding while waiting, through replacement and disconnect", async () => {
		const path = "index.md";
		store().edit(path, "draft at home");
		pendingRepository = "example/other";
		emit({ bindingChanged: true });
		await settled();
		const home = bump();
		emit(home);
		await settled();
		expect(store()).toMatchObject({ pendingRepository, drafts: { [path]: { text: "draft at home" } } });

		snapshot = { ...home, binding: "other" };
		pendingRepository = undefined;
		emit({ bindingChanged: true });
		await settled();
		expect(store()).toMatchObject({ pendingRepository: null, drafts: {}, snapshot: { binding: "other" } });
		store().edit(path, "other draft");
		snapshot = null;
		emit({ bindingChanged: true });
		await settled();
		expect(store()).toMatchObject({ drafts: {}, snapshot: null });
		snapshot = home;
		emit({ bindingChanged: true });
		await settled();
		expect(store().drafts[path]?.text).toBe("draft at home");
		expect(saves).toHaveLength(0);
		await store().save(path);
		expect(saves).toMatchObject([{ binding: "home", markdown: "draft at home" }]);
	});

	it("pins edits and management to the shown binding and drops a late result after a switch", async () => {
		await store().create("new.md", "# New");
		await store().rename("new.md", "moved.md");
		expect(saves.map(save => save.binding)).toEqual(["home", "home"]);
		const gate = Promise.withResolvers<void>();
		const manage = vi.spyOn(api, "manage").mockImplementationOnce(async () => {
			await gate.promise;
			return { snapshot: null };
		});
		const leaving = store().manage({ op: "disconnect" });
		expect(manage).toHaveBeenCalledWith({ op: "disconnect", binding: "home" });
		snapshot = { ...bump(), binding: "another" };
		emit({ bindingChanged: true });
		await settled();
		gate.resolve();
		await leaving;
		expect(store()).toMatchObject({ phase: "connected", snapshot: { binding: "another" } });
	});

	it("ignores a pending login returned after a newer disconnect", async () => {
		const gate = Promise.withResolvers<void>();
		snapshot = null;
		pendingRepository = "example/home";
		const read = api.read;
		vi.spyOn(api, "read").mockImplementationOnce(async request => {
			const reply = await read(request);
			await gate.promise;
			return reply;
		});
		const delayed = store().refresh();
		pendingRepository = undefined;
		emit({ bindingChanged: true });
		await settled();
		gate.resolve();
		await delayed;
		expect(store()).toMatchObject({ phase: "disconnected", pendingRepository: null });
	});

	it("keeps the host-selected curator across saves and pushes for this binding only", async () => {
		const curator = { mode: "ai", model: "Chosen" } as const;
		const pipeline: HomePipeline = {
			completedTurns: 4,
			trackerPreserved: 3,
			checksVerified: 2,
			candidatesCreated: 1,
			queued: 1,
			published: 0,
			rejected: 0,
			droppedByReason: { missing_session_generation: 1, waiting_for_quorum: 1 },
			nextCuratorAt: 7890,
			quorumStatus: { requiredVotes: 2, receivedVotes: 1, reason: "head_mismatch" },
		};
		const automation = { lastSyncAt: 1234, curatorDevice: { name: "Studio" }, jitHits: 3, autoSkills: 2, pipeline };
		snapshot = { ...bump(), curator, automation };
		await store().refresh();
		snapshot = { ...snapshot, curator: undefined, automation: undefined };
		store().edit("index.md", "changed");
		await store().save("index.md");
		expect(store().snapshot).toMatchObject({ curator, automation });
		emit(bump());
		expect(store().snapshot).toMatchObject({ curator, automation });
		snapshot = { ...snapshot, binding: "other" };
		await store().refresh();
		expect(store().snapshot?.curator).toBeUndefined();
		expect(store().snapshot?.automation).toBeUndefined();
	});

	it("takes the newest role reading even when the repository changes during it", async () => {
		const older = Promise.withResolvers<void>();
		const latest = Promise.withResolvers<void>();
		const read = api.read;
		const hold = (gate: Promise<void>) => async (request: HomeRead) => {
			const answer = await read(request);
			await gate;
			return answer;
		};
		vi.spyOn(api, "read").mockImplementationOnce(hold(older.promise)).mockImplementationOnce(hold(latest.promise));
		if (!snapshot) throw new Error("no snapshot");
		snapshot = { ...snapshot, curator: { mode: "ai", model: "Old" } };
		const stale = store().refresh();
		snapshot = { ...snapshot, curator: { mode: "rules" } };
		const current = store().refresh();
		snapshot = { ...snapshot, curator: undefined };
		const pushed = bump();
		emit(pushed);
		latest.resolve();
		await current;
		older.resolve();
		await stale;
		expect(store().snapshot).toMatchObject({ generation: pushed.generation, curator: { mode: "rules" } });
	});

	it("reads the next model after an automatic run rotates the curator pool", async () => {
		snapshot = { ...bump(), pendingProposals: 1, curator: { mode: "ai", model: "First" } };
		await store().refresh();
		const finished = { ...bump(), pendingProposals: 0, curator: undefined };
		snapshot = { ...finished, curator: { mode: "ai", model: "Next" } };
		emit(finished);
		await settled();
		expect(store().snapshot).toEqual(snapshot);
	});

	it("reads the list and the open document again when only the generation moved", async () => {
		const head = store().snapshot?.head;
		await store().create("made offline.md", "x\n");
		await settled();
		expect(store().nodes.map(item => item.path)).toContain("made offline.md");
		store().open("index.md");
		await settled();
		files.set("index.md", "edited outside\n");
		files.set("outside.md", "x\n");
		emit(bump());
		await settled();
		expect(store().nodes.map(item => item.path)).toContain("outside.md");
		expect(store().documents["index.md"]?.markdown).toBe("edited outside\n");
		expect(store().snapshot?.head).toBe(head);
	});

	it("takes the next generation as it is and reads the status after a gap", async () => {
		reads.mockClear();
		emit(bump());
		await settled();
		expect(reads.mock.calls.flat()).not.toContain("status");
		bump();
		emit(bump());
		await settled();
		expect(reads.mock.calls.flat()).toContain("status");
		expect(store().snapshot?.generation).toBe(4);
	});

	it("ignores an old generation and another computer's repository", async () => {
		reads.mockClear();
		if (!snapshot) throw new Error("no snapshot");
		emit({ ...snapshot, sync: "conflict" });
		emit({ ...snapshot, binding: "theirs", generation: 9, ownerDevice: "device" });
		await settled();
		expect(reads).not.toHaveBeenCalled();
		expect(store().snapshot).toMatchObject({ binding: "home", sync: "clean" });
	});

	it("shows another repository's documents alone", async () => {
		files.clear();
		files.set("other.md", "x");
		snapshot = { ...(snapshot as HomeSnapshot), binding: "second", generation: 1 };
		await store().refresh();
		await settled();
		expect(store().nodes.map(item => item.path)).toEqual(["other.md"]);
		expect(store()).toMatchObject({ path: "other.md", documents: {}, drafts: {}, back: [] });
	});

	it("holds nothing once disconnected", async () => {
		await store().manage({ op: "disconnect" });
		expect(store()).toMatchObject({ phase: "disconnected", nodes: [], documents: {}, path: null });
	});
});

it("shows the index page, with its text, before anything was opened", async () => {
	store().reset();
	await store().refresh();
	await settled();
	expect(store()).toMatchObject({ path: "index.md", documents: { "index.md": { markdown: "one\ntwo\nthree\n" } } });
});

it("goes back and forward, and keeps pane widths within their limits", async () => {
	store().open("b.md");
	store().step("back");
	expect(store().path).toBe("index.md");
	store().step("forward");
	expect(store().path).toBe("b.md");
	store().setPanes({ left: 9999, right: 1 });
	expect(store().panes).toMatchObject({ left: 260, right: 240 });
});
