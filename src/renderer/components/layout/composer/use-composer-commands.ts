/**
 * The tab's slash commands (stock's plus the GUI's own), kept current across sidecar startup and extension reloads.
 */
import { useEffect, useMemo, useState } from "react";
import type { AvailableCommand } from "../../../../shared/rpc-types";
import { loadCommandMenu } from "../../../lib/command-menu";
import type { TabRpc } from "../../../lib/tab-rpc";
import { createsBotChat, useIsBotTab } from "../../../stores/bots";
import type { SessionStore } from "../../../stores/session";
import { sessionRuntimeStore } from "../../../stores/session-runtime-context";

export function useComposerCommands({
	rpc,
	status,
	sessionId,
	runtimeTabId,
}: {
	rpc: TabRpc;
	status: string;
	sessionId: string | null;
	runtimeTabId: string | null;
}): AvailableCommand[] {
	const [commands, setCommands] = useState<AvailableCommand[]>([]);
	const botChat = useIsBotTab(runtimeTabId);
	useEffect(() => {
		let cancelled = false;
		// Without the registry (a chunk that will not load) the agent's own commands still complete.
		const show = async (stock: AvailableCommand[]) => {
			const next = await loadCommandMenu().then(
				({ withGuiCommands }) => withGuiCommands(stock),
				() => stock,
			);
			if (!cancelled) setCommands(next);
		};
		const unsubscribe = window.omp.events.onTabCommandsUpdate((next, tabId) => {
			if (!cancelled && tabId === runtimeTabId) void show(next);
		});
		const load = () => {
			if (status !== "ready" || !runtimeTabId) return;
			// A read a dropped link or a closed bridge fails keeps the commands shown; the next ready reads again.
			void rpc
				.getAvailableCommands()
				.then(res => {
					if (
						cancelled ||
						sessionRuntimeStore<SessionStore>(runtimeTabId, "session")?.getState().sessionId !== sessionId ||
						!res.success
					)
						return;
					const data = res.data as { commands?: AvailableCommand[] } | undefined;
					return show(data?.commands ?? []);
				})
				.catch(() => undefined);
		};
		load();
		return () => {
			cancelled = true;
			unsubscribe();
		};
	}, [status, sessionId, runtimeTabId, rpc]);
	return useMemo(
		() => (botChat ? commands.filter(command => !createsBotChat(command.name.toLowerCase())) : commands),
		[botChat, commands],
	);
}
