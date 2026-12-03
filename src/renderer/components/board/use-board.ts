/**
 * What the all-sessions page reads: this computer's session list and every online paired computer's, with each
 * computer's summaries (`stores/hosted-sessions.ts`, the one source of what a session is doing). The lists are the
 * sidebar's own feeds (`stores/session-list.ts`): held while the page shows, read once per change. Each computer's
 * active local profile scopes both, as its sidebar does: a project another profile owns stays off the board, though a
 * tab there is still open and its summary still live.
 */
import { useEffect, useMemo, useState } from "react";
import { botRowOwners } from "../../../shared/bot-row-owners";
import type { SessionInfo } from "../../../shared/ipc-types";
import { sessionPathOptionsForPlatform } from "../../../shared/session-path-match";
import type { SessionSummary } from "../../../shared/session-summary";
import { inForeignProject, profileScopedSessions, type SidebarProjectsState } from "../../../shared/sidebar-projects";
import { useSessionList } from "../../hooks/use-session-list";
import { useBotsStore } from "../../stores/bots";
import { LOCAL_SUMMARIES, summariesOf, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { usePairedHosts } from "../../stores/remote";
import { sessionListFeed } from "../../stores/session-list";
import { useProjectList, useSidebarProjects } from "../../stores/sidebar-projects";
import type { BoardComputer } from "./board-cards";

const NO_ROWS: readonly SessionInfo[] = [];
const NO_SUMMARIES: readonly SessionSummary[] = [];

/** A computer's sessions and summaries as its active local profile shows them (the same arrays when it hides none). */
function profileScoped(
	list: Pick<SidebarProjectsState, "foreign" | "worktrees"> | undefined,
	sessions: readonly SessionInfo[],
	summaries: readonly SessionSummary[],
): Pick<BoardComputer, "sessions" | "summaries"> {
	if (!list?.foreign || list.foreign.length === 0) return { sessions, summaries };
	return {
		sessions: profileScopedSessions([...sessions], list),
		summaries: summaries.filter(summary => !inForeignProject(list, summary.cwd)),
	};
}

export function useBoardComputers(): BoardComputer[] {
	const hosts = usePairedHosts();
	const bots = useBotsStore(store => store.state.bots);
	const { sessions: listed } = useSessionList("global");
	// This computer's active local profile: another profile's projects stay off the board, as off the sidebar.
	const projectList = useProjectList();
	// Each paired host's list names what its own active profile hides (read over the link, as its sidebar section does).
	const lists = useSidebarProjects(state => state.lists);
	const summaries = useHostedSessionsStore(state => state.summaries);
	const online = useMemo(
		() =>
			hosts
				.filter(host => host.state === "online")
				.map(host => host.deviceId)
				.join("\n"),
		[hosts],
	);
	useEffect(() => {
		for (const id of online ? online.split("\n") : []) useSidebarProjects.getState().load(id);
	}, [online]);
	const [hostLists, setHostLists] = useState<ReadonlyMap<string, readonly SessionInfo[]>>(new Map());
	useEffect(() => {
		const feeds = (online ? online.split("\n") : []).map(id => ({ id, feed: sessionListFeed("global", id) }));
		const read = () => setHostLists(new Map(feeds.map(({ id, feed }) => [id, feed.store.getState().sessions])));
		const releases = feeds.map(({ feed }) => feed.retain());
		const stops = feeds.map(({ feed }) => feed.store.subscribe(read));
		read();
		return () => {
			for (const stop of stops) stop();
			for (const release of releases) release();
		};
	}, [online]);
	return useMemo(
		() => [
			{
				...profileScoped(projectList, listed, summaries[LOCAL_SUMMARIES]?.sessions ?? NO_SUMMARIES),
				botsRoot: projectList.botsRoot,
				botRows: botRowOwners(bots.filter(bot => !bot.device)),
			},
			// A computer whose link is down shows nothing: its last summaries may be long over.
			...hosts
				.filter(host => host.state === "online")
				.map(host => ({
					device: host.deviceId,
					botsRoot: lists[host.deviceId]?.botsRoot,
					botRows: botRowOwners(
						bots.filter(bot => bot.device === host.deviceId),
						sessionPathOptionsForPlatform(host.platform),
					),
					name: host.name,
					...(host.platform ? { platform: host.platform } : {}),
					...profileScoped(
						lists[host.deviceId],
						hostLists.get(host.deviceId) ?? NO_ROWS,
						summariesOf({ summaries }, host.deviceId),
					),
				})),
		],
		[listed, projectList, lists, summaries, hosts, hostLists, bots],
	);
}
