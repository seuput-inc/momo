import { FolderPlus, Inbox } from "lucide-react";
import type { useT } from "../../lib/i18n";
import type { ContextMenuItem } from "../common";

export interface FolderActions {
	pick?: () => void;
	inbox: () => void;
}

export function folderMenu(t: ReturnType<typeof useT>, actions: FolderActions, disabled = false): ContextMenuItem[] {
	return [
		...(actions.pick
			? [{ id: "folder", label: t("folders.attach"), icon: FolderPlus, onSelect: actions.pick, disabled }]
			: []),
		{ id: "received", label: t("folders.inbox"), icon: Inbox, onSelect: actions.inbox },
	];
}
