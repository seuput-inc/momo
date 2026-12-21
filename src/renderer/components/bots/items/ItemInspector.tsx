/**
 * One item in its list's place with Back to the list (Orca's `BotItemPane.tsx`): the bot page's Items tab
 * (`ItemsPane`) and the side panel's bot Home (`BotInspectorHome`) draw it. The listed row shows at once; the item's
 * whole history comes from the core's item read (`useItemHistory`), the one source both read.
 */
import type { Bot } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { useT } from "../../../lib/i18n";
import { itemCounts, listedItem, listedItemByNumber, useBotsStore } from "../../../stores/bots";
import { Button } from "../../common";
import { BotItemPage } from "./BotItemPage";
import { useItemHistory } from "./item-detail";

export function ItemInspector({
	bot,
	id,
	summary,
	order,
	onBack,
	onStep,
}: {
	bot: Bot;
	id: string | number;
	summary?: ListedItem;
	order: readonly string[];
	onBack: () => void;
	onStep: (place: string) => void;
}) {
	const t = useT();
	const row = useBotsStore(s =>
		typeof id === "string"
			? listedItem(s.state, bot.device, id)
			: listedItemByNumber(s.state, bot.device, bot.id, id),
	);
	const online = useBotsStore(s => !bot.device || !!s.state.remote?.find(host => host.device === bot.device)?.online);
	const archiveRevision = useBotsStore(() => (row ? undefined : itemCounts(bot.device, bot.id)?.archiveRevision));
	const legacy = row && row.bot === bot.id && "events" in row ? row : undefined;
	const signal = row ?? archiveRevision;
	const { detail, evidenceCurrent, earlier, error, paging, retry } = useItemHistory(
		bot.id,
		id,
		bot.device,
		signal,
		!!legacy,
		online,
	);
	const history = detail?.item;
	const item =
		legacy ??
		(history && row && row.bot === bot.id && row.version > history.version
			? { ...history, ...row, question: row.question, wait: row.wait, snoozedUntil: row.snoozedUntil }
			: (history ?? (row?.bot === bot.id ? row : summary)));
	const failure = error && (
		<div role="alert">
			{error}{" "}
			<Button onClick={retry} size="sm" variant="ghost">
				{t("common.retry")}
			</Button>
		</div>
	);
	return item ? (
		<BotItemPage
			bot={bot}
			item={item}
			evidenceCurrent={evidenceCurrent}
			asks={detail?.asks}
			order={order}
			onBack={onBack}
			onStep={onStep}
			earlier={detail?.beforeEvent ? earlier : undefined}
			paging={paging}
			failure={failure}
		/>
	) : (
		<div className="p-3">
			<Button onClick={onBack} size="sm" variant="ghost">
				{t("bots.items.view.back")}
			</Button>
			{typeof id === "number" && <span className="tabular-nums">#{id}</span>}
			{failure}
		</div>
	);
}
