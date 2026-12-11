/**
 * The phone's work sheet (#48, sheet C2; #121): the rail's summary line pulled up, a bottom sheet over the transcript
 * and the one place a phone reads the session's work. From the top, each fact once, parted by hairlines:
 * - the meters (the accounts' windows and this session's metered charge, the board's own line);
 * - the panel's view: a bot's chat gets its Home (Needs you with its replies, Workers with Merge and Stop, then Items,
 *   Routines and Identity folded to one line each), a project session its Work view (worktree, todos, changes, checks,
 *   running ports);
 * - the board's zones that view does not list (`BoardSheet`), each one line until a tap opens it: under a bot's
 *   Workers what its chat runs now, its todos and what the turn left; over a session's Work view its questions and
 *   what runs now. A tap on a row that leads elsewhere acts and closes the sheet.
 * Every control in it is at least 40 px tall (`[data-sheet-kind="work-rail"]`, composer.css). It opens with the focus
 * on the sheet itself, never on its first control. Loaded on the rail's first tap.
 */
import { type MouseEvent, useCallback, useEffect, useState } from "react";
import type { Bot } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { useWorkBoardStore } from "../../../stores/work-board";
import { BotInspectorHome } from "../../bots/BotInspectorHome";
import { Sheet } from "../../common";
import { WorkSummaryPanel } from "../../panels/WorkSummaryPanel";
import { SummaryBoard, type ZoneOpen } from "../work-board/board-parts";
import { BoardMeters, type BoardSheet, WorkBoard } from "../work-board/WorkBoard";

/**
 * The board's part of the sheet, on its summary: Needs you listed, every other zone one line. The zones opened are
 * this open's alone (the sheet unmounts when it closes); the docked folds are read, never written, as in the strip.
 */
function SheetBoard({
	kind,
	pane,
	reveal,
	onAct,
}: {
	kind: BoardSheet;
	pane: HTMLElement;
	reveal: number;
	onAct: () => void;
}) {
	// A sheet a reveal opened ("show the run") starts on the run's zone.
	const [zones, setZones] = useState<ZoneOpen>(() => (reveal > 0 ? { autopilot: true } : {}));
	// The docked board's folds as the rail read them before this open (`SummaryLine` hydrates them).
	const [folded] = useState(() => useWorkBoardStore.getState().collapsed);
	useEffect(() => {
		if (reveal > 0) setZones(previous => ({ ...previous, autopilot: true }));
	}, [reveal]);
	const setZone = useCallback((id: keyof ZoneOpen, value: boolean) => {
		setZones(previous => ({ ...previous, [id]: value }));
	}, []);
	// A row that leads elsewhere (a question's card, a subagent, a child's tab) acts first, then the sheet gives way;
	// a zone's fold and a row that opens in place keep it.
	const act = (event: MouseEvent<HTMLDivElement>) => {
		const row = event.target instanceof Element ? event.target.closest("button.omp-work-board-row") : null;
		if (row && !row.hasAttribute("data-board-expands")) onAct();
	};
	return (
		<div className="omp-work-sheet-board" data-work-sheet-board="" onClick={act}>
			<SummaryBoard chevronEnd folded={folded} onChange={setZone} open={zones}>
				<WorkBoard pane={pane} sheet={kind} />
			</SummaryBoard>
		</div>
	);
}

export default function WorkRailSheet({
	bot,
	open,
	onClose,
	pane,
	reveal = 0,
}: {
	bot: Bot | undefined;
	open: boolean;
	onClose: () => void;
	/** The session pane the rail sits in: where a board row finds the card it leads to. */
	pane: HTMLElement;
	/** Moves once per "show the run" meant for this pane. */
	reveal?: number;
}) {
	const t = useT();
	const meters = <BoardMeters sheet />;
	const board = <SheetBoard kind={bot ? "bot" : "session"} onAct={onClose} pane={pane} reveal={reveal} />;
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
				{bot ? (
					<BotInspectorHome bot={bot} onQuestion={onClose} sheet sheetHead={meters} sheetWork={board} />
				) : (
					// One scroller for the three: the Work view keeps its whole height under the board's opened zones.
					<div className="min-h-0 overflow-y-auto overscroll-contain" data-work-sheet-scroll="">
						{meters}
						{board}
						<WorkSummaryPanel />
					</div>
				)}
			</div>
		</Sheet>
	);
}
