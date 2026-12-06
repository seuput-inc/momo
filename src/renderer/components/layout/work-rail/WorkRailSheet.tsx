/**
 * The phone's work sheet (#48, sheet C2): the rail's summary line pulled up into the panel's own view, a bottom sheet
 * over the transcript. A bot's chat gets its Home (Needs you with its replies, Workers with Merge and Stop, Items,
 * Routines, Identity, the last three folded to one line each), a project session its Work view (worktree, todos, changes, checks, running ports). Every control
 * in it is at least 40 px tall (`[data-sheet-kind="work-rail"]`, composer.css). It opens with
 * the focus on the sheet itself, never on its first control. Loaded on the rail's first tap.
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
			{/* No control takes the opening focus: the sheet came from a tap on a summary line, and a ring drawn around its
			    first link (the question) reads as a selection nobody made. Tab still enters at the first control. */}
			<div className="flex min-h-0 flex-col" data-dialog-nofocus="">
				{bot ? <BotInspectorHome bot={bot} sheet /> : <WorkSummaryPanel />}
			</div>
		</Sheet>
	);
}
