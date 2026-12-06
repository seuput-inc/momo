/**
 * The phone's work sheet (#48, sheet C2): the rail's summary line pulled up into the panel's own view, a bottom sheet
 * over the transcript. A bot's chat gets its Home (Needs you with its replies, Workers with Merge and Stop, Items,
 * Routines, Identity), a project session its Work view (worktree, todos, changes, checks, running ports). Every control
 * in it is at least 40 px tall (`[data-sheet-kind="work-rail"]`, composer.css). Loaded on the rail's first tap.
 */
import type { Bot } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { BotInspectorHome } from "../../bots/BotInspectorHome";
import { Sheet } from "../../common";
import { WorkSummaryPanel } from "../../panels/WorkSummaryPanel";

export default function WorkRailSheet({
	bot,
	open,
	onClose,
}: {
	bot: Bot | undefined;
	open: boolean;
	onClose: () => void;
}) {
	const t = useT();
	return (
		<Sheet
			bodyClassName="flex min-h-0 flex-col overflow-auto"
			kind="work-rail"
			onClose={onClose}
			open={open}
			placement="bottom"
			title={bot ? bot.name : t("workRail.sheetTitle")}
		>
			{bot ? <BotInspectorHome bot={bot} /> : <WorkSummaryPanel />}
		</Sheet>
	);
}
