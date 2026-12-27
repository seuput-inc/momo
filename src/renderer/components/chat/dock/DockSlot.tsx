import { useViewChunk, viewChunk } from "../view-chunk";
import { DockFrame, useDockCards } from "./DockFrame";
import { useIslandActivity } from "./use-island-activity";

const dock = viewChunk(() => import("./WorkspaceDock"));

// Keep the feeds in their own slot so a background job update never renders the todo editor.
function IslandSlot() {
	const activity = useIslandActivity();
	const views = useViewChunk(dock, activity.shown);
	return views ? <views.IslandView {...activity} /> : null;
}

function CardsSlot() {
	const cards = useDockCards();
	const views = useViewChunk(dock, cards.goalVisible || cards.todoVisible);
	return views ? <views.DockCards {...cards} /> : null;
}

/** The loaded views own their exits, including the last counts shown before work ended. */
export function DockSlot() {
	return (
		<DockFrame island={<IslandSlot />}>
			<CardsSlot />
		</DockFrame>
	);
}
