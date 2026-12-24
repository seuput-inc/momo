/**
 * Unsaved edits of a bot's SOUL.md and MEMORY.md, by the bot's page (`botPageKey`). They live here and not in the editor
 * (`BotSettings.tsx`), so a look at Items, Back or another tab never drops them, and closing the bot's tab can ask first
 * (`closePageTab` in lib/strip-tabs.ts; the question is drawn by `PageTabArea`).
 */
import { create } from "zustand";
import type { BotFile } from "../../shared/bots";

export type BotDraftFile = "SOUL.md" | "MEMORY.md";

export interface BotFileDraft {
	/** The file as it was read: a save says it is this one that was edited. */
	base: BotFile;
	content: string;
}

interface BotFileDrafts {
	drafts: Record<string, Partial<Record<BotDraftFile, BotFileDraft>>>;
	/** The page tab whose close waits for "Discard". */
	closing: string | null;
}

export const useBotFileDrafts = create<BotFileDrafts>()(() => ({ drafts: {}, closing: null }));

/** Keeps the edit, or forgets it (null, or the text is the file's again). */
export function setBotFileDraft(bot: string, file: BotDraftFile, draft: BotFileDraft | null): void {
	useBotFileDrafts.setState(({ drafts }) => {
		const { [file]: _, ...rest } = drafts[bot] ?? {};
		const { [bot]: __, ...others } = drafts;
		const own = draft && draft.content !== draft.base.content ? { ...rest, [file]: draft } : rest;
		return { drafts: Object.keys(own).length > 0 ? { ...others, [bot]: own } : others };
	});
}

/** The bot's files with unsaved edits. */
export const unsavedBotFiles = (bot: string): BotDraftFile[] =>
	Object.keys(useBotFileDrafts.getState().drafts[bot] ?? {}) as BotDraftFile[];

export function dropBotFileDrafts(bot: string): void {
	useBotFileDrafts.setState(({ drafts: { [bot]: _, ...drafts } }) => ({ drafts }));
}
