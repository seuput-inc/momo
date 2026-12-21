import { describe, expect, it, vi } from "vitest";
import type { ComposerImage } from "../../../stores/composer";
import { draftKeys, loadDraft, saveDraft } from "./draft-persistence";

/** The values `setItem` stored, in order. */
function recordWrites(storage: Storage): string[] {
	const written: string[] = [];
	const setItem = storage.setItem.bind(storage);
	storage.setItem = (key, value) => {
		written.push(value);
		setItem(key, value);
	};
	return written;
}

function memoryStorage(): Storage {
	const items = new Map<string, string>();
	return {
		get length() {
			return items.size;
		},
		clear: () => items.clear(),
		getItem: key => items.get(key) ?? null,
		key: index => [...items.keys()][index] ?? null,
		removeItem: key => {
			items.delete(key);
		},
		setItem: (key, value) => {
			items.set(key, value);
		},
	};
}

describe("composer draft persistence", () => {
	it("keeps file-only drafts across a folder handoff without turning attachment paths into editable text", () => {
		const storage = memoryStorage();
		const before = { session: "old", folder: "work" };
		const next = { session: "new", folder: "work" };
		const attachments = ["/web-uploads/1/report 1.xlsx", { name: "notes.txt", content: "a\nb" }];
		expect(saveDraft(storage, before, "", { attachments, now: 1 })).toBe("saved");
		expect(loadDraft(storage, next, 2, 3)).toEqual({ text: "", attachments, at: 3 });
		expect(loadDraft(storage, next, 4)).toEqual({ text: "", attachments, at: 3 });
		const literal = JSON.stringify({ text: "", attachments });
		saveDraft(storage, next, literal);
		expect(loadDraft(storage, next, 5)?.text).toBe(literal);
		expect(loadDraft(storage, next, 5)?.attachments).toBeUndefined();
	});
	it("keeps a session's draft for its next load and drops it once sent", () => {
		const storage = memoryStorage();
		const keys = draftKeys({ sessionFile: "/s/a.jsonl", sessionId: "a", cwd: "/p", empty: false });
		if (!keys) throw new Error("keys");
		saveDraft(storage, keys, "half a thought", { now: 10 });
		expect(loadDraft(storage, keys, 20)?.text).toBe("half a thought");
		saveDraft(storage, keys, "", { now: 30 });
		expect(loadDraft(storage, keys, 40)).toBeUndefined();
	});

	it("files drafts per device and has no key before the session is known", () => {
		const storage = memoryStorage();
		expect(draftKeys({ cwd: "/p", empty: true })).toBeUndefined();
		const local = draftKeys({ sessionFile: "/s/a.jsonl", empty: false });
		const remote = draftKeys({ device: "studio", sessionFile: "/s/a.jsonl", empty: false });
		if (!local || !remote) throw new Error("keys");
		saveDraft(storage, local, "here", { now: 1 });
		expect(loadDraft(storage, remote, 2)).toBeUndefined();
	});

	it("hands an empty session's draft to the next empty session in that folder after a relaunch, once", () => {
		const storage = memoryStorage();
		const before = draftKeys({ sessionFile: "/s/old.jsonl", cwd: "/p", empty: true });
		const after = draftKeys({ sessionFile: "/s/new.jsonl", cwd: "/p", empty: true });
		const another = draftKeys({ sessionFile: "/s/other.jsonl", cwd: "/p", empty: true });
		if (!before || !after || !another) throw new Error("keys");
		saveDraft(storage, before, "typed before quitting", { now: 100 });
		// A tab opened in this page life never copies a draft another open tab is typing.
		expect(loadDraft(storage, another, 50)).toBeUndefined();
		// After the relaunch (the page started later), the new empty session takes it, and only it.
		expect(loadDraft(storage, after, 200, 210)?.text).toBe("typed before quitting");
		expect(loadDraft(storage, another, 200, 220)).toBeUndefined();
		expect(loadDraft(storage, after, 300)?.text).toBe("typed before quitting");
	});

	it("never brings back a folder draft its session already sent", () => {
		const storage = memoryStorage();
		const typing = draftKeys({ sessionFile: "/s/a.jsonl", cwd: "/p", empty: true });
		const sent = draftKeys({ sessionFile: "/s/a.jsonl", cwd: "/p", empty: false });
		const fresh = draftKeys({ sessionFile: "/s/b.jsonl", cwd: "/p", empty: true });
		if (!typing || !sent || !fresh) throw new Error("keys");
		saveDraft(storage, typing, "first prompt", { now: 10 });
		saveDraft(storage, sent, "", { now: 20 });
		expect(loadDraft(storage, fresh, 100)).toBeUndefined();
	});

	it("survives unreadable storage", () => {
		const storage = memoryStorage();
		storage.setItem("omp.composerDrafts", "{not json");
		const keys = draftKeys({ sessionId: "a", empty: false });
		if (!keys) throw new Error("keys");
		expect(loadDraft(storage, keys, 1)).toBeUndefined();
		saveDraft(storage, keys, "fresh", { now: 2 });
		expect(loadDraft(storage, keys, 3)?.text).toBe("fresh");
	});

	it("writes only the draft that changed, never the other 49 again", () => {
		const storage = memoryStorage();
		const text = (i: number) => `draft ${i} `.repeat(200);
		for (let i = 0; i < 50; i++) saveDraft(storage, { session: `local|session|s${i}` }, text(i), { now: i + 1 });
		const written = recordWrites(storage);
		const stringify = vi.spyOn(JSON, "stringify");
		saveDraft(storage, { session: "local|session|s7" }, "draft 7 edited", { now: 100 });
		const serialized = stringify.mock.results.map(result => String(result.value)).join("\n");
		stringify.mockRestore();
		const stored = written.join("\n");
		expect(stored).toContain("draft 7 edited");
		for (let i = 0; i < 50; i++) {
			if (i === 7) continue;
			expect(stored).not.toContain(`draft ${i} `);
			expect(serialized).not.toContain(`draft ${i} `);
		}
		// The edit and a few lines of bookkeeping, not 50 drafts of 1,600 characters.
		expect(stored.length).toBeLessThan(4000);
		expect(loadDraft(storage, { session: "local|session|s3" }, 200)?.text).toBe(text(3));
		expect(loadDraft(storage, { session: "local|session|s7" }, 200)?.text).toBe("draft 7 edited");
		// Saving what is already saved writes nothing.
		written.length = 0;
		saveDraft(storage, { session: "local|session|s7" }, "draft 7 edited", { now: 101 });
		expect(written).toEqual([]);
	});

	it("moves the drafts of the old single entry to their own on first use, losing none", () => {
		const storage = memoryStorage();
		const picture = { id: "p1", name: "p.png", mimeType: "image/png" };
		const legacy = {
			"local|session|/s/a.jsonl": { text: "draft a", at: 10 },
			"local|session|/s/new.jsonl": { text: "typed before quitting", at: 20, images: [picture] },
			"local|folder|/p": {
				text: "typed before quitting",
				at: 20,
				session: "local|session|/s/new.jsonl",
				images: [picture],
			},
			"studio|session|/s/b.jsonl": { text: "on the host", at: 5 },
			"local|session|picture-only": { text: "", at: 7, images: [picture] },
		};
		storage.setItem("omp.composerDrafts", JSON.stringify(legacy));
		const a = draftKeys({ sessionFile: "/s/a.jsonl", empty: false });
		const host = draftKeys({ device: "studio", sessionFile: "/s/b.jsonl", empty: false });
		const typed = draftKeys({ sessionFile: "/s/new.jsonl", cwd: "/p", empty: true });
		const next = draftKeys({ sessionFile: "/s/next.jsonl", cwd: "/p", empty: true });
		if (!a || !host || !typed || !next) throw new Error("keys");
		expect(loadDraft(storage, a, 100)).toEqual({ text: "draft a", at: 10 });
		// Moved, so the old entry is no longer read or written.
		expect(storage.getItem("omp.composerDrafts")).toBeNull();
		expect(loadDraft(storage, host, 100)).toEqual({ text: "on the host", at: 5 });
		expect(loadDraft(storage, typed, 100)).toEqual({ text: "typed before quitting", at: 20, images: [picture] });
		expect(loadDraft(storage, { session: "local|session|picture-only" }, 100)).toEqual({
			text: "",
			at: 7,
			images: [picture],
		});
		// The folder copy still goes to the next empty session there after a relaunch, once.
		expect(loadDraft(storage, next, 100, 150)).toEqual({ text: "typed before quitting", at: 150, images: [picture] });
		expect(
			loadDraft(storage, draftKeys({ sessionFile: "/s/other.jsonl", cwd: "/p", empty: true })!, 200),
		).toBeUndefined();
		// A draft another window of the old version wrote meanwhile is moved too, and the newer of two copies wins.
		storage.setItem(
			"omp.composerDrafts",
			JSON.stringify({
				"local|session|/s/a.jsonl": { text: "draft a, later", at: 30 },
				"local|session|/s/c.jsonl": { text: "draft c", at: 31 },
				"studio|session|/s/b.jsonl": { text: "older than the moved one", at: 1 },
			}),
		);
		expect(loadDraft(storage, a, 100)?.text).toBe("draft a, later");
		expect(loadDraft(storage, { session: "local|session|/s/c.jsonl" }, 100)?.text).toBe("draft c");
		expect(loadDraft(storage, host, 100)?.text).toBe("on the host");
		expect(storage.getItem("omp.composerDrafts")).toBeNull();
	});

	describe("pictures", () => {
		const keys = draftKeys({ sessionFile: "/s/a.jsonl", empty: false });
		if (!keys) throw new Error("keys");
		const files = () => ({
			put: vi.fn(async (_id: string, _content: ComposerImage["content"]) => {}),
			read: vi.fn(async (_id: string): Promise<string | null> => null),
			remove: vi.fn(async (_id: string) => {}),
		});
		const shot: ComposerImage = {
			content: { type: "image", data: "AAAA", mimeType: "image/png" },
			preview: "data:image/png;base64,AAAA",
			name: "shot.png",
		};

		it("files a picture once by reference and brings the reference back with the draft", () => {
			const storage = memoryStorage();
			const kept = files();
			saveDraft(storage, keys, "look", { now: 1, pictures: [shot], files: kept });
			saveDraft(storage, keys, "look at this", { now: 2, pictures: [shot], files: kept });
			expect(kept.put).toHaveBeenCalledTimes(1);
			const [id, content] = kept.put.mock.calls[0] ?? [];
			expect(content).toBe(shot.content);
			for (let i = 0; i < storage.length; i++) expect(storage.getItem(storage.key(i) ?? "")).not.toContain("AAAA");
			expect(loadDraft(storage, keys, 3)).toMatchObject({
				text: "look at this",
				images: [{ id, name: "shot.png", mimeType: "image/png" }],
			});
		});

		it("keeps a picture-only draft and the reference of one that went missing", () => {
			const storage = memoryStorage();
			const kept = files();
			const missing = { ref: { id: "gone", name: "gone.png", mimeType: "image/png" }, status: "missing" as const };
			saveDraft(storage, keys, "", { now: 1, pictures: [missing], files: kept });
			expect(loadDraft(storage, keys, 2)?.images).toEqual([missing.ref]);
			expect(kept.put).not.toHaveBeenCalled();
			expect(kept.remove).not.toHaveBeenCalled();
		});

		it("deletes the kept files once the draft is sent or cleared", () => {
			const storage = memoryStorage();
			const kept = files();
			saveDraft(storage, keys, "look", { now: 1, pictures: [shot], files: kept });
			const id = kept.put.mock.calls[0]?.[0];
			saveDraft(storage, keys, "", { now: 2, files: kept });
			expect(kept.remove.mock.calls).toEqual([[id]]);
			expect(loadDraft(storage, keys, 3)).toBeUndefined();
		});

		it("deletes a picture when its draft ages out, never while a folder copy still names it", () => {
			const storage = memoryStorage();
			const kept = files();
			const first = draftKeys({ sessionFile: "/s/first.jsonl", cwd: "/p", empty: true });
			if (!first) throw new Error("keys");
			saveDraft(storage, first, "oldest", { now: 1, pictures: [shot], files: kept });
			const id = kept.put.mock.calls[0]?.[0];
			// The session entry and its folder copy are two of the 50: 48 newer drafts keep both.
			for (let i = 0; i < 48; i++) saveDraft(storage, { session: `s${i}` }, "newer", { now: 10 + i, files: kept });
			expect(kept.remove).not.toHaveBeenCalled();
			saveDraft(storage, { session: "last" }, "newest", { now: 100, files: kept });
			expect(kept.remove).not.toHaveBeenCalled();
			saveDraft(storage, { session: "later" }, "newest", { now: 101, files: kept });
			expect(kept.remove.mock.calls).toEqual([[id]]);
		});
	});
});
