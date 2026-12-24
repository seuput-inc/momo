/** What a page tab shows (`layout/PageTabArea.tsx`): a bot group's room, or a bot's page on the view the tab keeps. */
import { Bot as BotIcon, UsersRound } from "lucide-react";
import { useEffect } from "react";
import { useT } from "../../lib/i18n";
import { closePageTab } from "../../lib/strip-tabs";
import { ensureBots, useBotsStore } from "../../stores/bots";
import { type PageTab, setPageTabView } from "../../stores/page-tabs";
import { Button, EmptyState } from "../common";
import { BotPane } from "./BotPane";
import { botPageKey, botPageTab } from "./bot-page";
import { BotRoom } from "./rooms/BotRoom";
import { useBotFacts } from "./use-bot-facts";

/** Its bot or group is not in the list: its computer has not been read yet, or no longer answers for it. */
function Missing({ tab }: { tab: PageTab }) {
	const t = useT();
	const live = useBotsStore(s => s.live);
	if (!live) return <div aria-label={t("common.loading")} className="flex-1" role="status" />;
	return (
		<EmptyState
			actions={
				<Button onClick={() => closePageTab(tab.id)} variant="secondary">
					{t("common.close")}
				</Button>
			}
			icon={tab.kind === "room" ? <UsersRound /> : <BotIcon />}
			title={t(tab.kind === "room" ? "bots.groups.gone" : "bots.page.gone")}
		/>
	);
}

function RoomTab({ tab }: { tab: PageTab }) {
	const room = useBotsStore(s => s.state.rooms?.find(known => known.id === tab.key));
	if (!room) return <Missing tab={tab} />;
	return (
		<BotRoom
			key={room.id}
			onTab={view => setPageTabView(tab.id, view)}
			room={room}
			tab={tab.view === "items" ? "items" : "room"}
		/>
	);
}

function BotTab({ tab }: { tab: PageTab }) {
	const bots = useBotsStore(s => s.state.bots);
	const bot = bots.find(known => botPageKey(known.id, known.device) === tab.key);
	const fact = useBotFacts(bots).get(tab.key);
	if (!bot || !fact) return <Missing tab={tab} />;
	return (
		<BotPane
			bot={bot}
			facts={fact}
			onDeleted={() => closePageTab(tab.id)}
			onTab={view => setPageTabView(tab.id, view)}
			tab={botPageTab(tab.view)}
		/>
	);
}

export function PageTabView({ tab }: { tab: PageTab }) {
	useEffect(() => ensureBots(), []);
	return tab.kind === "room" ? <RoomTab tab={tab} /> : <BotTab tab={tab} />;
}
