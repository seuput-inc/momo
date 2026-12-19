import type { Bot } from "../../../shared/bots";
import { useBotsStore } from "../../stores/bots";
import { type SessionTab, useTabsStore } from "../../stores/tabs";

const a = "thread_before";
const b = "thread_after";
// A feed that still says A → B cannot distinguish an early B from a late return to A.
// A reused tab may also hold an entirely unrelated B, even on a host that supplies aliases.
export const botHandoffs = [false, true].flatMap(aliases =>
	[
		{ phase: "tab", live: b, listed: a, previous: b },
		{ phase: "feed", live: a, listed: b, previous: a },
		{ phase: "settled", live: b, listed: b, previous: a },
		{ phase: "return", live: a, listed: b, previous: a },
		{ phase: "independent", live: b, listed: b, previous: "thread_other" },
	].map(state => ({ ...state, aliases, blocked: aliases && state.live !== state.listed })),
);

export function handoff(bot: Bot, { phase, live, listed, previous, aliases }: (typeof botHandoffs)[number]) {
	const backend = { kind: "provider_cli", provider: "codex" } as const;
	const resumeHandle = { backend, nativeId: live };
	const owner = { backend, resumeHandle };
	const tab: SessionTab = {
		id: "handoff",
		device: bot.device,
		kind: "agent",
		status: "ready",
		unreadDone: false,
		title: "Switching",
		cwd: bot.folder,
		sessionPath: live,
		...owner,
	};
	const target = {
		...bot,
		sessions: [...bot.sessions, ...(phase === "independent" ? [a] : []), listed],
		sessionAliases: aliases ? { [previous]: listed } : undefined,
	};
	const apply = () => {
		const show = (path: string) =>
			useTabsStore.setState(({ tabs }) => ({
				tabs: [
					...tabs.filter(row => row.id !== tab.id),
					{ ...tab, sessionPath: path, resumeHandle: { backend, nativeId: path } },
				],
			}));
		const list = () => useBotsStore.setState({ state: { bots: [target], items: [] } });
		show(a);
		if (phase === "feed") list();
		else {
			show(b);
			list();
			if (phase === "return") show(a);
		}
	};
	return { tab, target, owner, apply };
}
