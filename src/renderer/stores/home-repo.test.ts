/** The home repo page's state: typed text is never lost to a save, another device or a change of repository. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HomeChanged, HomeNode, HomeRead, HomeSave, HomeSnapshot } from "../../shared/home-repo";
import { flushTimeout } from "../test-support/clock";
import { homeError, useHomeRepoStore } from "./home-repo";

const files = new Map<string, string>();
let snapshot: HomeSnapshot | null;
let listeners: ((event: HomeChanged) => void)[];
let saves: HomeSave[];
let beforeSave: ((request: HomeSave) => void) | null;
const reads = vi.fn();
const store = useHomeRepoStore.getState;
const blobOf = (text: string) => `blob:${text}`;
const settled = () => flushTimeout();

const node = (path: string): HomeNode => ({
	path,
	title: path,
	blob: blobOf(files.get(path) ?? ""),
	status: "active",
	pinned: false,
	tags: [],
	appliesTo: [],
});
const bump = (): HomeSnapshot => {
	if (!snapshot) throw new Error("not_connected");
	const generation = snapshot.generation + 1;
	snapshot = { ...snapshot, generation, head: `head-${generation}` };
	return snapshot;
};

const api = {
	read: async (request: HomeRead) => {
		reads(request.op);
		switch (request.op) {
			case "status":
				return {
					op: "status",
					snapshot,
					repository: snapshot && { id: "1", repository: "example/home", branch: "main", private: true },
				};
			case "tree":
				return { op: "tree", documents: [...files.keys()].map(node), truncated: false };
			case "document": {
				const markdown = files.get(request.path);
				if (markdown === undefined) throw new Error("invalid_path");
				return { op: "document", path: request.path, blob: blobOf(markdown), markdown };
			}
			default:
				throw new Error("invalid_path");
		}
	},
	save: async (request: HomeSave) => {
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
	manage: async () => {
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
	saves = [];
	beforeSave = null;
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

describe("changes from elsewhere", () => {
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
	expect(store().panes).toMatchObject({ left: 420, right: 176 });
});
