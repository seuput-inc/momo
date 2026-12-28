import { useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot } from "../../shared/bots";
import { isDefaultBotFolder } from "../../shared/momo-paths";
import { normalizeSessionPathKey } from "../../shared/session-path-match";
import { useBotsStore } from "../stores/bots";
import { sessionPathOptionsForDevice } from "../stores/remote";

function key(cwd: string, device?: string) {
	const path = normalizeSessionPathKey(cwd, sessionPathOptionsForDevice(device));
	return `${device ?? ""}\0${path.normalize("NFC")}`;
}

/** A label for the exact registered folder on its host. Keep custom projects, descendants and real paths intact. */
export function botFolderNames(bots: readonly Pick<Bot, "device" | "folder" | "name">[]) {
	const names = new Map<string, string>();
	for (const bot of bots) {
		if (isDefaultBotFolder(bot.folder)) names.set(key(bot.folder, bot.device), bot.name);
	}
	return (cwd: string, device?: string) => (names.size ? names.get(key(cwd, device)) : undefined);
}

export function useBotFolderName() {
	const bots = useBotsStore(useShallow(state => state.state.bots));
	return useMemo(() => botFolderNames(bots), [bots]);
}
