/**
 * Who and what may reach a bot, for its settings: this computer's bot carries it on its row; a paired computer's bot
 * is asked for it on its own computer (`BotsCall` `access`), painted from the last read of this run meanwhile.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { type Bot, type BotAccess, canChooseLegacyPeers } from "../../../shared/bots";
import { lastRead, rememberRead } from "../../lib/last-read";
import { useRemoteStore } from "../../stores/remote";

const NO_PEERS: BotAccess["peers"] = [];

export interface BotAccessRead {
	/** Null until its computer answered once. */
	access: BotAccess | null;
	/** Its computer did not answer: away, or its Momo is older. */
	failed: boolean;
	/** Reads it again after a change. */
	reload: () => Promise<void>;
}

export function useBotAccess(bot: Bot): BotAccessRead {
	const { id, device } = bot;
	const peers = useRemoteStore(s => s.state?.host.peers ?? NO_PEERS);
	const key = `bot-access:${id}`;
	const [read, setRead] = useState<BotAccess | undefined>(() =>
		device === undefined ? undefined : lastRead<BotAccess>(device, key),
	);
	const [failed, setFailed] = useState(false);
	const reload = useCallback(async () => {
		if (device === undefined) return;
		try {
			const found = await window.omp.bots.access(id, device);
			// Its MCP server names and folders stay out of this computer's storage.
			rememberRead(device, key, found, false);
			setRead(found);
			setFailed(false);
		} catch {
			setFailed(true);
		}
	}, [id, device, key]);
	const link = useRemoteStore(s => s.state?.hosts.find(host => host.deviceId === device)?.state);
	// Read again when its computer comes back.
	useEffect(() => {
		if (link === "offline") setFailed(true);
		else void reload();
	}, [link, reload]);
	const own = useMemo<BotAccess>(
		() => ({
			undecided: canChooseLegacyPeers(bot),
			skillProjects: bot.skillProjects ?? [],
			hostMcp: bot.hostMcp ?? null,
			peers,
		}),
		[bot, peers],
	);
	return { access: device === undefined ? own : (read ?? null), failed, reload };
}
