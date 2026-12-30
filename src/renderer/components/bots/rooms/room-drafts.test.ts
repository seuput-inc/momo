import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ROOM_FILES_MAX } from "../../../../shared/bots";
import { ROOM_FILES_TAB, UPLOAD_PART_BYTES } from "../../../../shared/ipc-types";
import { useBotsStore } from "../../../stores/bots";
import { useToastStore } from "../../../stores/toast";
import {
	attachRoomFiles,
	attachRoomFolder,
	postRoomDraft,
	removeRoomFile,
	reviewRoomFolders,
	roomFolderTarget,
	setRoomText,
	useRoomDrafts,
} from "./room-drafts";

const t = ((key: string, params?: Record<string, unknown>) =>
	params ? `${key} ${JSON.stringify(params)}` : key) as never;
const file = (name: string, type = "", size = 3) => {
	const made = new File([new Uint8Array(3)], name, { type, lastModified: 1 });
	Object.defineProperty(made, "size", { value: size });
	return made;
};
const R = { id: "r" };
const picture = (name: string) => file(name, "image/png");
const draft = () => useRoomDrafts.getState().r;
const toasts = () => useToastStore.getState().toasts.map(({ message, title }) => `${title ?? ""}${message ?? ""}`);

const uploadToHost = vi.fn();
const command = vi.fn();
const cancel = vi.fn(async (_id: string) => ({ ok: true }));

beforeEach(() => {
	vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:preview");
	vi.spyOn(URL, "revokeObjectURL").mockReset();
	uploadToHost
		.mockReset()
		.mockImplementation(async (_tab: string, sent: File) => ({ ok: true, path: `/up/${sent.name}` }));
	command.mockReset().mockResolvedValue(undefined);
	cancel.mockClear();
	vi.stubGlobal("window", { omp: { bots: { folders: { cancel } }, fs: { pathForFile: () => "", uploadToHost } } });
	useBotsStore.setState({ command });
	useRoomDrafts.setState({}, true);
	useToastStore.setState({ toasts: [] });
});
afterEach(() => vi.unstubAllGlobals());

describe("a group's draft", () => {
	it("releases only the removed grant and holds the rest through retries with files and pictures", async () => {
		await attachRoomFiles(R, [picture("diagram.png"), file("notes.txt")], t);
		const target = roomFolderTarget(R);
		attachRoomFolder(target, "First", "a", "Crew");
		attachRoomFolder(target, "Second", "b", "Crew");
		removeRoomFile(R, draft().files[2].id);
		expect(cancel.mock.calls).toEqual([["a"]]);
		command.mockRejectedValueOnce(new Error("offline"));
		expect(await postRoomDraft(R, t)).toBe(false);
		expect(draft().files.map(file => file.name)).toEqual(["diagram.png", "notes.txt", "Second"]);
		expect(cancel.mock.calls).toEqual([["a"]]);
		expect(URL.revokeObjectURL).not.toHaveBeenCalled();
		expect(await postRoomDraft(R, t)).toBe(true);
		expect(command.mock.calls[1]).toEqual(command.mock.calls[0]);
		expect(command.mock.calls[1][0]).toMatchObject({
			messageId: target.messageId,
			text: "[Image #1]",
			attachments: [{ path: "/up/diagram.png" }, { path: "/up/notes.txt" }],
			folders: [{ selectionId: "b" }],
		});
		expect(cancel.mock.calls).toEqual([["a"], ["b"]]);
		expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:preview");
	});

	it("starts a fresh review for an expired grant without reusing a different device's draft", async () => {
		const remote = { ...R, device: "other" };
		setRoomText(R, "check");
		setRoomText(remote, "check");
		const old = roomFolderTarget(R);
		attachRoomFolder(old, "First", "a", "Crew");
		attachRoomFolder(roomFolderTarget(remote), "First", "b", "Crew");
		command.mockRejectedValueOnce(new Error("expired"));
		expect(await postRoomDraft(R, t)).toBe(false);
		expect(draft().retryFolders).toBe(true);
		reviewRoomFolders(R);
		expect(cancel.mock.calls).toEqual([["a"]]);
		expect(await postRoomDraft(R, t)).toBe(false);
		expect(await postRoomDraft(remote, t)).toBe(true);
		expect(command.mock.calls[1][0]).toMatchObject({ device: "other", folders: [{ selectionId: "b" }] });
		const fresh = roomFolderTarget(R);
		expect(fresh.messageId).not.toBe(old.messageId);
		attachRoomFolder(fresh, "First", "c", "Crew");
		expect(await postRoomDraft(R, t)).toBe(true);
		expect(command.mock.calls[2][0]).toMatchObject({ messageId: fresh.messageId, folders: [{ selectionId: "c" }] });
		expect(cancel.mock.calls).toEqual([["a"], ["b"], ["c"]]);
	});

	it("keeps approval bound to one trimmed post and never revives it after editing and undoing", async () => {
		setRoomText(R, "  @Ada check ");
		const first = roomFolderTarget(R);
		expect(first).toEqual({ roomId: "r", device: null, text: "@Ada check", messageId: expect.any(String) });
		attachRoomFolder(first, "Design", "a", "Crew");
		const second = roomFolderTarget(R);
		expect(second).toEqual(first);
		attachRoomFolder(second, "Images", "b", "Crew");
		setRoomText(R, "@Other check");
		setRoomText(R, "@Ada check");
		expect(cancel.mock.calls).toEqual([["a"], ["b"]]);
		expect(await postRoomDraft(R, t)).toBe(false);
		expect(command).not.toHaveBeenCalled();
		const fresh = roomFolderTarget(R);
		expect(fresh.messageId).not.toBe(first.messageId);
		attachRoomFolder(fresh, "Design", "c", "Crew");
		expect(await postRoomDraft(R, t)).toBe(false);
		attachRoomFolder(roomFolderTarget(R), "Images", "d", "Crew");
		expect(await postRoomDraft(R, t)).toBe(true);
		expect(cancel.mock.calls).toEqual([["a"], ["b"], ["c"], ["d"]]);
		expect(command).toHaveBeenCalledExactlyOnceWith({
			action: "roomPost",
			id: "r",
			messageId: fresh.messageId,
			text: "@Ada check",
			folders: [{ selectionId: "c" }, { selectionId: "d" }],
		});
	});

	it("does not reuse a failed post's approvals for changed attachments or merged text", async () => {
		setRoomText(R, "first");
		const initial = roomFolderTarget(R);
		attachRoomFolder(initial, "Design", "first", "Crew");
		command.mockRejectedValueOnce(new Error("offline"));
		expect(await postRoomDraft(R, t)).toBe(false);
		await attachRoomFiles(R, [file("notes.txt")], t);
		expect(await postRoomDraft(R, t)).toBe(false);
		expect(command).toHaveBeenCalledTimes(1);
		const next = roomFolderTarget(R);
		expect(next.messageId).not.toBe(initial.messageId);
		attachRoomFolder(next, "Design", "second", "Crew");
		const response = Promise.withResolvers<void>();
		command.mockReturnValueOnce(response.promise);
		const posting = postRoomDraft(R, t);
		await vi.waitFor(() => expect(command).toHaveBeenCalledTimes(2));
		setRoomText(R, "next");
		response.reject(new Error("lost"));
		expect(await posting).toBe(false);
		expect(draft().text).toBe("first\n\nnext");
		expect(await postRoomDraft(R, t)).toBe(false);
		expect(command).toHaveBeenCalledTimes(2);
	});

	it("counts group folder references toward the file limit and keeps a folder-only post", async () => {
		const target = roomFolderTarget(R);
		for (let i = 0; i < ROOM_FILES_MAX; i++) attachRoomFolder(target, String(i), String(i), "Crew");
		await attachRoomFiles(R, [file("extra.txt")], t);
		expect(uploadToHost).not.toHaveBeenCalled();
		expect(await postRoomDraft(R, t)).toBe(true);
		expect(command.mock.calls[0][0].folders).toHaveLength(ROOM_FILES_MAX);
		expect(command.mock.calls[0][0].attachments).toBeUndefined();
	});
	it("posts words and files, each file by where it landed", async () => {
		setRoomText(R, " look ");
		await attachRoomFiles(R, [file("a.png", "image/png"), file("part.glb")], t);
		expect(uploadToHost.mock.calls.map(call => call[0])).toEqual([ROOM_FILES_TAB, ROOM_FILES_TAB]);
		expect(draft().files.map(({ name, preview }) => [name, preview])).toEqual([
			["a.png", "blob:preview"],
			["part.glb", undefined],
		]);
		await postRoomDraft(R, t);
		expect(command).toHaveBeenCalledWith({
			action: "roomPost",
			id: "r",
			text: "look [Image #1]",
			messageId: expect.any(String),
			attachments: [{ path: "/up/a.png" }, { path: "/up/part.glb" }],
		});
		expect(draft()).toBeUndefined();
		expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:preview");
	});

	it("numbers accepted pictures in delivery order even with files, a video sheet and a deleted tag", async () => {
		const a = picture("a.png");
		await attachRoomFiles(
			R,
			[a, file("notes.txt"), a, file("clip.webm", "video/webm"), picture("b.png"), picture("c.png")],
			t,
		);
		expect(draft().text).toBe("[Image #1] [Image #2] [Image #3] ");
		setRoomText(R, "compare [Image #2] [Image #3] with [Image #3] and [Image #9]");
		removeRoomFile(R, draft().files.find(f => f.name === "b.png")!.id);
		expect(draft().text).toBe("compare [Image #2] with [Image #2] and [Image #9]");
		await postRoomDraft(R, t);
		expect(command.mock.calls[0][0]).toMatchObject({
			text: "compare [Image #2] with [Image #2] and [Image #9]",
			attachments: [
				{ path: "/up/a.png" },
				{ path: "/up/notes.txt" },
				{ path: "/up/c.png" },
				{ path: "/up/clip.webm" },
			],
		});
	});

	it("restores only surviving pictures before a new draft when an upload fails during a post", async () => {
		const upload = Promise.withResolvers<{ ok: false }>();
		uploadToHost.mockImplementationOnce(() => upload.promise);
		const attached = attachRoomFiles(R, [picture("lost.png"), picture("kept.png")], t);
		const posted = postRoomDraft(R, t);
		setRoomText(R, "next");
		await attachRoomFiles(R, [file("notes.txt"), picture("next.png")], t);
		upload.resolve({ ok: false });
		await attached;
		expect(await posted).toBe(false);
		expect(draft().text).toBe("[Image #1]\n\nnext [Image #2] ");
		expect(draft().files.map(f => f.name)).toEqual(["kept.png", "notes.txt", "next.png"]);
		expect(command).not.toHaveBeenCalled();
	});

	it("offsets the next draft's own pictures when the post comes back", async () => {
		await attachRoomFiles(R, [picture("one.png"), file("notes.txt")], t);
		const post = Promise.withResolvers<void>();
		command.mockReturnValueOnce(post.promise);
		const posted = postRoomDraft(R, t);
		await attachRoomFiles(R, [picture("two.png")], t);
		post.reject(new Error("link lost"));
		expect(await posted).toBe(false);
		expect(draft().text).toBe("[Image #1]\n\n[Image #2] ");
		await postRoomDraft(R, t);
		expect(command.mock.calls[1][0].text).toBe("[Image #1]\n\n[Image #2]");
	});

	it("waits for a file still arriving, and comes back to the box when it does not land", async () => {
		const answers: ((answer: unknown) => void)[] = [];
		uploadToHost.mockImplementation(() => new Promise(resolve => answers.push(resolve)));
		setRoomText(R, "look");
		void attachRoomFiles(R, [file("a.txt"), file("b.txt")], t);
		await vi.waitFor(() => expect(answers).toHaveLength(2));
		const posted = postRoomDraft(R, t);
		expect(draft()).toMatchObject({ text: "", files: [], posting: { text: "look" } });
		answers[0]({ ok: true, path: "/up/a.txt" });
		await Promise.resolve();
		expect(command).not.toHaveBeenCalled();
		answers[1]({ ok: false, code: "disk_full" });
		await posted;
		expect(command).not.toHaveBeenCalled();
		expect(draft()).toMatchObject({ text: "look", files: [{ name: "a.txt", path: "/up/a.txt" }], posting: null });
		expect(toasts().join()).toContain("input.files.localDiskFull");
	});

	it("gives a refused post back, with what was written since, and sends it again as the same post", async () => {
		command.mockRejectedValueOnce(new Error("link lost"));
		setRoomText(R, "look");
		await attachRoomFiles(R, [file("a.txt")], t);
		await postRoomDraft(R, t);
		expect(draft()).toMatchObject({ text: "look", files: [{ path: "/up/a.txt" }] });
		await postRoomDraft(R, t);
		const [first, again] = command.mock.calls.map(([request]) => request);
		expect(again).toEqual(first);
		// Changed, it is another post.
		command.mockRejectedValueOnce(new Error("link lost"));
		setRoomText(R, "one");
		await postRoomDraft(R, t);
		setRoomText(R, "two");
		await postRoomDraft(R, t);
		expect(command.mock.calls[2][0].messageId).not.toBe(command.mock.calls[3][0].messageId);
	});

	it("keeps the words that did not go before those written meanwhile, whichever way the post failed", async () => {
		// The upload fails while the next words are written.
		let answer: (answer: unknown) => void = () => {};
		uploadToHost.mockImplementationOnce(() => new Promise(resolve => (answer = resolve)));
		setRoomText(R, "first");
		void attachRoomFiles(R, [file("a.txt")], t);
		await vi.waitFor(() => expect(uploadToHost).toHaveBeenCalled());
		let posted = postRoomDraft(R, t);
		setRoomText(R, "second");
		answer({ ok: false, code: "disk_full" });
		await posted;
		expect(draft()).toMatchObject({ text: "first\n\nsecond", files: [], posting: null });

		// The post itself is refused, with a file of its own and one attached since.
		let refuse: (cause: Error) => void = () => {};
		command.mockImplementationOnce(() => new Promise((_, reject) => (refuse = reject)));
		setRoomText(R, "first");
		await attachRoomFiles(R, [file("a.txt")], t);
		posted = postRoomDraft(R, t);
		await vi.waitFor(() => expect(command).toHaveBeenCalled());
		setRoomText(R, "second");
		await attachRoomFiles(R, [file("b.txt")], t);
		refuse(new Error("link lost"));
		await posted;
		expect(draft().text).toBe("first\n\nsecond");
		expect(draft().files.map(({ name }) => name)).toEqual(["a.txt", "b.txt"]);
		// Both together are another post than the one that failed.
		await postRoomDraft(R, t);
		const [failed, again] = command.mock.calls.map(([request]) => request);
		expect(again).toMatchObject({
			text: "first\n\nsecond",
			attachments: [{ path: "/up/a.txt" }, { path: "/up/b.txt" }],
		});
		expect(again.messageId).not.toBe(failed.messageId);

		// Only blank space since, or only files before: nothing to put between them.
		command.mockRejectedValue(new Error("link lost"));
		setRoomText(R, "first");
		posted = postRoomDraft(R, t);
		setRoomText(R, "\n");
		await posted;
		expect(draft().text).toBe("first");
		setRoomText(R, "");
		await attachRoomFiles(R, [file("c.txt")], t);
		posted = postRoomDraft(R, t);
		setRoomText(R, "second");
		await posted;
		expect(draft()).toMatchObject({ text: "second", files: [{ name: "c.txt" }] });
	});

	it("stops a file taken out on its way", async () => {
		let signal: AbortSignal | undefined;
		uploadToHost.mockImplementation((_tab, _file, options) => {
			signal = options.signal;
			return new Promise((_, reject) => signal?.addEventListener("abort", () => reject(signal?.reason)));
		});
		const attached = attachRoomFiles(R, [file("clip.mp4", "video/mp4", UPLOAD_PART_BYTES * 2)], t);
		await vi.waitFor(() => expect(signal).toBeDefined());
		expect(draft().files[0].whole).toBe(false);
		removeRoomFile(R, draft().files[0].id);
		await attached;
		expect(signal?.aborted).toBe(true);
		expect(draft()).toBeUndefined();
		expect(toasts()).toEqual([]);
	});

	it("refuses folders, empty files, repeats and more than a post carries, saying so", async () => {
		const folder = file("src");
		await attachRoomFiles(R, [folder, file("empty.txt", "", 0), file("a.txt"), file("a.txt")], t, new Set([folder]));
		expect(draft().files.map(({ name }) => name)).toEqual(["a.txt"]);
		await attachRoomFiles(
			R,
			Array.from({ length: ROOM_FILES_MAX }, (_, n) => file(`${n}.txt`)),
			t,
		);
		expect(draft().files).toHaveLength(ROOM_FILES_MAX);
		const said = toasts().join();
		for (const key of ["files.folder", "files.empty", "files.duplicates", "files.max"]) expect(said).toContain(key);
	});

	it("goes to the computer that keeps the group, apart from the same group here", async () => {
		const far = { id: "r", device: "mini" };
		useBotsStore.setState({
			state: { bots: [], items: [], remote: [{ device: "mini", name: "Mini", online: true, bots: [], items: [] }] },
		});
		// The path a page's own upload would have here says nothing to that computer.
		vi.stubGlobal("window", { omp: { fs: { pathForFile: () => "/here/a.png", uploadToHost } } });
		setRoomText(R, "here");
		setRoomText(far, "there");
		await attachRoomFiles(far, [file("a.png")], t);
		expect(uploadToHost.mock.calls.map(call => call[0])).toEqual(["~rooms:mini"]);
		await postRoomDraft(far, t);
		expect(command.mock.calls).toEqual([
			[
				expect.objectContaining({
					id: "r",
					device: "mini",
					text: "there [Image #1]",
					attachments: [{ path: "/up/a.png" }],
				}),
			],
		]);
		expect(draft()).toMatchObject({ text: "here", files: [] });
		uploadToHost.mockResolvedValue({ ok: false, code: "disk_full" });
		await attachRoomFiles(far, [file("b.png")], t);
		expect(toasts().join()).toContain('input.files.hostDiskFull {"name":"b.png","device":"Mini"}');
	});
});
