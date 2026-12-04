import { describe, expect, it, vi } from "vitest";
import { type ProjectMenuActions, type ProjectMenuFacts, projectMenuItems } from "./project-menu";

const t = (key: string) => key;

const facts: ProjectMenuFacts = { pinned: false, muted: false, canMoveUp: true, canMoveDown: true, archivable: 2 };
const noop = () => {};
const every: ProjectMenuActions = {
	newAgent: noop,
	newWorktree: noop,
	rename: noop,
	togglePin: noop,
	toggleMute: noop,
	moveUp: noop,
	moveDown: noop,
	archiveAll: noop,
	remove: noop,
};

const build = (over: Partial<ProjectMenuFacts> = {}, actions: ProjectMenuActions = every) =>
	projectMenuItems({ facts: { ...facts, ...over }, actions, t });

describe("projectMenuItems", () => {
	it("lists new sessions, edits, then one Delete last, each group set apart", () => {
		const items = build();
		expect(items.map(item => item.id)).toEqual([
			"group-new-agent",
			"group-new-worktree",
			"group-rename",
			"group-move-up",
			"group-move-down",
			"group-pin",
			"group-mute",
			"group-archive-all",
			"group-delete",
		]);
		expect(items.filter(item => item.separatorBefore).map(item => item.id)).toEqual([
			"group-new-agent",
			"group-rename",
			"group-delete",
		]);
		expect(items.at(-1)).toMatchObject({ label: "common.delete", danger: true });
	});

	it("offers Move to profile among the edits only where the list moves projects between local profiles", () => {
		const moveToProfile = vi.fn();
		const items = build({}, { ...every, moveToProfile });
		const item = items.find(entry => entry.id === "group-move-to-profile");
		expect(item).toMatchObject({ label: "sidebar.menu.moveToProfile" });
		expect(items.map(entry => entry.id).indexOf("group-move-to-profile")).toBe(
			items.map(entry => entry.id).indexOf("group-rename") + 1,
		);
		item?.onSelect?.();
		expect(moveToProfile).toHaveBeenCalledOnce();
		expect(build().map(entry => entry.id)).not.toContain("group-move-to-profile");
	});

	it("has no separate Remove from sidebar: Delete is the only way a project leaves", () => {
		expect(build().map(item => item.label)).not.toContain("sidebar.menu.removeProject");
		expect(build().filter(item => item.id === "group-delete")).toHaveLength(1);
	});

	it("leaves out an action the list does not support, never a disabled item (a host's project)", () => {
		const items = projectMenuItems({
			facts: { ...facts, pinned: false, archivable: 0 },
			actions: { moveUp: noop, moveDown: noop, remove: noop },
			t,
		});
		expect(items.map(item => item.id)).toEqual(["group-move-up", "group-move-down", "group-delete"]);
		expect(items.filter(item => item.separatorBefore).map(item => item.id)).toEqual([
			"group-move-up",
			"group-delete",
		]);
	});

	it("is just Delete when nothing else is supported", () => {
		expect(projectMenuItems({ facts, actions: { remove: noop }, t }).map(item => item.id)).toEqual(["group-delete"]);
	});

	it("disables a move that has nowhere to go and Archive all with nothing to archive", () => {
		const items = build({ canMoveUp: false, canMoveDown: false, archivable: 0 });
		const byId = (id: string) => items.find(item => item.id === id);
		expect(byId("group-move-up")?.disabled).toBe(true);
		expect(byId("group-move-down")?.disabled).toBe(true);
		expect(byId("group-archive-all")?.disabled).toBe(true);
		expect(byId("group-delete")?.disabled).toBeUndefined();
	});

	it("names Unpin for a pinned project and runs each action it is given", () => {
		const remove = vi.fn();
		const items = projectMenuItems({ facts: { ...facts, pinned: true }, actions: { ...every, remove }, t });
		expect(items.find(item => item.id === "group-pin")?.label).toBe("sidebar.menu.unpin");
		items.find(item => item.id === "group-delete")?.onSelect();
		expect(remove).toHaveBeenCalledOnce();
	});

	it("mutes an unmuted project's notifications and unmutes a muted one", () => {
		const toggleMute = vi.fn();
		const mute = build({}, { ...every, toggleMute }).find(item => item.id === "group-mute");
		expect(mute?.label).toBe("sidebar.menu.mute");
		mute?.onSelect();
		expect(toggleMute).toHaveBeenCalledOnce();
		expect(build({ muted: true }).find(item => item.id === "group-mute")?.label).toBe("sidebar.menu.unmute");
	});

	it("opens the folder in the file manager and copies its path right after the new-session items", () => {
		const openFolder = vi.fn();
		const copyPath = vi.fn();
		const items = projectMenuItems({ facts, actions: { ...every, openFolder, copyPath }, t, platform: "mac" });
		expect(items.map(item => item.id).slice(0, 5)).toEqual([
			"group-new-agent",
			"group-new-worktree",
			"group-open-folder",
			"group-copy-path",
			"group-rename",
		]);
		expect(items.filter(item => item.separatorBefore).map(item => item.id)).toEqual([
			"group-new-agent",
			"group-open-folder",
			"group-rename",
			"group-delete",
		]);
		expect(items.find(item => item.id === "group-open-folder")?.label).toBe("sidebar.menu.openInFinder");
		items.find(item => item.id === "group-open-folder")?.onSelect();
		items.find(item => item.id === "group-copy-path")?.onSelect();
		expect(openFolder).toHaveBeenCalledOnce();
		expect(copyPath).toHaveBeenCalledOnce();
		const windows = projectMenuItems({ facts, actions: { ...every, openFolder }, t, platform: "windows" });
		expect(windows.find(item => item.id === "group-open-folder")?.label).toBe("sidebar.menu.openInExplorer");
		// A host's project copies its path but no file manager here can open it: the list gives no openFolder.
		expect(build({}, { remove: noop, copyPath }).map(item => item.id)).toEqual(["group-copy-path", "group-delete"]);
	});
});
