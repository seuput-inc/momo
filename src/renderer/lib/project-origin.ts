import { useCallback, useEffect } from "react";
import {
	isMomoWorktreeFolder,
	type ProjectOrigin,
	projectDisplayName,
	worktreeFolderSlug,
} from "../../shared/project-origin";
import { useProjectOrigins } from "../stores/project-origins";
import { useBotFolderName } from "./bot-folder-name";
import { useT } from "./i18n";

/** How a folder presents itself: the name to show, the tooltip with the full path, and what git says it is. */
export interface ProjectName {
	/** The registered name of a default bot folder, also used in place of its path in labels. */
	botName?: string;
	/** `acme-web` for a main checkout's folder, `acme-web · Parallel work` for a linked worktree. */
	name: string;
	/** The bot's name or the full path, including a linked worktree's original project. */
	tooltip: string;
	/** The origin when `cwd` is a linked worktree, else null. */
	worktree: ProjectOrigin | null;
	/** The main checkout the folder belongs to; the folder itself when git says nothing else. */
	root: string;
	/** git has answered that the folder is no repository, and its name is a worktree's (`gui-…-<hash>`): a removed worktree. */
	gone: boolean;
}

/**
 * Names folders for display. Asks main (git) about `cwds` and re-renders as the answers land; until then, and for a
 * folder git cannot place, the folder's own name shows (a worktree folder without Momo's `gui-…-<hash>` dressing).
 * A changed `version` asks again about the linked worktrees among them, so a removed one stops reading as a worktree;
 * a worktree asked about within `RECHECK_MS` is asked once that wait ends, however many versions came meanwhile.
 * The returned function reads any folder, asked for or not.
 */
export function useProjectNames(
	cwds: readonly string[],
	version?: unknown,
): (cwd: string, title?: string | null, device?: string) => ProjectName {
	const t = useT();
	const nameOfBot = useBotFolderName();
	const agentLabel = t("project.worktree.agent");
	const origins = useProjectOrigins(state => state.origins);
	const key = cwds.join("\n");
	// biome-ignore lint/correctness/useExhaustiveDependencies: `version` only re-runs the check.
	useEffect(() => {
		const list = key === "" ? [] : key.split("\n");
		useProjectOrigins.getState().request(list);
		useProjectOrigins.getState().recheck(list);
	}, [key, version]);
	return useCallback(
		(cwd, title, device) => {
			const botName = nameOfBot(cwd, device);
			if (botName) return { botName, name: botName, tooltip: botName, root: cwd, worktree: null, gone: false };
			const origin = device ? undefined : origins[cwd];
			const linked = origin?.worktree ? origin : null;
			const name = projectDisplayName(linked, worktreeFolderSlug(cwd) || cwd, agentLabel, title);
			return {
				name,
				tooltip: linked ? t("project.worktree.tooltip", { project: linked.project, path: cwd }) : cwd,
				worktree: linked,
				root: origin?.root ?? cwd,
				gone: origin === null && isMomoWorktreeFolder(cwd),
			};
		},
		[origins, agentLabel, t, nameOfBot],
	);
}
