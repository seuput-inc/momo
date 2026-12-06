import { relative } from "node:path";

/** The owning bot supplies its current home when omp starts and whenever the bot registry changes. */
let home = process.env.MOMO_BOT_TITLE_HOME;

export function setBotTitleHome(path: string | null | undefined): void {
	home = path ?? undefined;
}

export function hasFixedBotTitle(manager: { getSessionFile(): string | undefined }): boolean {
	if (!home) return false;
	const path = manager.getSessionFile();
	return Boolean(path && !relative(home, path));
}
