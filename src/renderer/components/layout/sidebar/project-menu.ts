/**
 * The one project-header menu, for this computer's list (Sidebar.tsx) and a paired host's (SidebarDevices.tsx, the
 * phone's page draws both): the list gathers the project's facts and the actions it supports, and this decides what
 * the menu holds and in what order. An action the list does not support is absent, never a disabled item (a host
 * has no project rename).
 *
 * Groups, each set apart: new sessions · open (the folder in Finder/Explorer, copy its path; Orca's worktree menu) ·
 * edit (rename, pin, move up and down, mute notifications, archive all) · Delete, last. There is ONE Delete: it takes the project out of its computer's project list, and its confirm
 * (`ProjectDeleteDialog`) offers to delete the project's saved sessions with it. There is no separate "Remove from
 * sidebar".
 */
import {
	Archive,
	ArrowDown,
	ArrowUp,
	Bell,
	BellOff,
	Copy,
	FolderOpen,
	FolderSearch,
	GitBranchPlus,
	Layers,
	Palette,
	Pencil,
	Pin,
	PinOff,
	SquareTerminal,
	Trash2,
	UsersRound,
} from "lucide-react";
import { type KeymapPlatform, PLATFORM } from "../../../lib/keymap";
import type { ContextMenuItem } from "../../common";

/** What is true of the project; every list answers these the same way. */
export interface ProjectMenuFacts {
	pinned: boolean;
	/** Its notifications are muted (this computer's projects only). */
	muted: boolean;
	canMoveUp: boolean;
	canMoveDown: boolean;
	/** Sessions "Archive all" can take (none held by a tab): zero disables the item. */
	archivable: number;
}

/** What the list can do with a project; an absent action leaves its item out. */
export interface ProjectMenuActions {
	newAgent?: () => void;
	newWorktree?: () => void;
	/** Opens the project's folder in Finder / Explorer (this computer's projects whose folder is there). */
	openFolder?: () => void;
	/** Copies the project's folder path. */
	copyPath?: () => void;
	rename?: () => void;
	togglePin?: () => void;
	executionHost?: () => void;
	toggleMute?: () => void;
	moveUp?: () => void;
	moveDown?: () => void;
	archiveAll?: () => void;
	/** A project whose folder is gone: find where it is now and move its sessions there. */
	locate?: () => void;
	/** Files it under a project group, or takes it out of one (a dialog). */
	moveToGroup?: () => void;
	/** Its color, emoji and preview (a dialog). */
	appearance?: () => void;
	/** Moves it, with its sessions, to another local profile of this computer (a dialog). */
	moveToProfile?: () => void;
	/** Opens the delete confirm. */
	remove: () => void;
}

type Translate = (key: string, params?: Record<string, string | number>) => string;

export interface ProjectMenuInput {
	facts: ProjectMenuFacts;
	actions: ProjectMenuActions;
	t: Translate;
	/** The platform whose file manager "Open in …" names. */
	platform?: KeymapPlatform;
}

export function projectMenuItems({ facts, actions, t, platform = PLATFORM }: ProjectMenuInput): ContextMenuItem[] {
	const create: ContextMenuItem[] = [];
	if (actions.newAgent)
		create.push({
			id: "group-new-agent",
			label: t("sidebar.menu.newAgentHere"),
			icon: SquareTerminal,
			onSelect: actions.newAgent,
		});
	if (actions.newWorktree)
		create.push({
			id: "group-new-worktree",
			label: t("sidebar.menu.newWorktreeHere"),
			icon: GitBranchPlus,
			onSelect: actions.newWorktree,
		});

	const open: ContextMenuItem[] = [];
	if (actions.openFolder)
		open.push({
			id: "group-open-folder",
			label: platform === "mac" ? t("sidebar.menu.openInFinder") : t("sidebar.menu.openInExplorer"),
			icon: FolderOpen,
			onSelect: actions.openFolder,
		});
	if (actions.copyPath)
		open.push({ id: "group-copy-path", label: t("sidebar.menu.copyPath"), icon: Copy, onSelect: actions.copyPath });

	const edit: ContextMenuItem[] = [];
	if (actions.locate)
		edit.push({
			id: "group-locate",
			label: t("sidebar.menu.locateFolder"),
			icon: FolderSearch,
			onSelect: actions.locate,
		});
	if (actions.rename)
		edit.push({ id: "group-rename", label: t("sidebar.menu.rename"), icon: Pencil, onSelect: actions.rename });
	if (actions.executionHost)
		edit.push({
			id: "group-execution-host",
			label: t("sidebar.menu.executionHost"),
			icon: SquareTerminal,
			onSelect: actions.executionHost,
		});
	if (actions.appearance)
		edit.push({
			id: "group-appearance",
			label: t("sidebar.menu.appearance"),
			icon: Palette,
			onSelect: actions.appearance,
		});
	if (actions.moveToGroup)
		edit.push({
			id: "group-move-to-group",
			label: t("sidebar.menu.moveToGroup"),
			icon: Layers,
			onSelect: actions.moveToGroup,
		});
	if (actions.moveToProfile)
		edit.push({
			id: "group-move-to-profile",
			label: t("sidebar.menu.moveToProfile"),
			icon: UsersRound,
			onSelect: actions.moveToProfile,
		});
	if (actions.moveUp)
		edit.push({
			id: "group-move-up",
			label: t("sidebar.menu.moveUp"),
			icon: ArrowUp,
			disabled: !facts.canMoveUp,
			onSelect: actions.moveUp,
		});
	if (actions.moveDown)
		edit.push({
			id: "group-move-down",
			label: t("sidebar.menu.moveDown"),
			icon: ArrowDown,
			disabled: !facts.canMoveDown,
			onSelect: actions.moveDown,
		});
	if (actions.togglePin)
		edit.push({
			id: "group-pin",
			label: facts.pinned ? t("sidebar.menu.unpin") : t("sidebar.menu.pin"),
			icon: facts.pinned ? PinOff : Pin,
			onSelect: actions.togglePin,
		});
	if (actions.toggleMute)
		edit.push({
			id: "group-mute",
			label: facts.muted ? t("sidebar.menu.unmute") : t("sidebar.menu.mute"),
			icon: facts.muted ? Bell : BellOff,
			onSelect: actions.toggleMute,
		});
	if (actions.archiveAll)
		edit.push({
			id: "group-archive-all",
			label: t("sidebar.menu.archiveAll"),
			icon: Archive,
			disabled: facts.archivable === 0,
			disabledReason: t("sidebar.archiveAllNone"),
			onSelect: actions.archiveAll,
		});

	const remove: ContextMenuItem[] = [
		{ id: "group-delete", label: t("common.delete"), icon: Trash2, danger: true, onSelect: actions.remove },
	];

	return [create, open, edit, remove]
		.filter(group => group.length > 0)
		.flatMap(group => group.map((item, index) => (index === 0 ? { ...item, separatorBefore: true } : item)));
}
