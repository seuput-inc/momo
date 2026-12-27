import type { ReactNode } from "react";
import { usePanelHoldsWork } from "../../../hooks/use-panel-holds-work";
import { useSubagentRosterPoll } from "../../../hooks/use-subagent-roster-poll";
import { useDisplayPreference } from "../../../lib/display-preferences";
import { useSessionStore } from "../../../stores/session";
import { selectTodoCardVisible, useTodoStore } from "../../../stores/todo";
import { PanelErrorBoundary } from "../../common";
import { useWorkspaceDockFocus, WorkspaceDockFocusProvider } from "./WorkspaceDockFocus";

export function useDockCards() {
	const goal = useSessionStore(state => state.goal !== null);
	const showGoal = useDisplayPreference("goalStatusInFooter");
	const todoVisible = useTodoStore(selectTodoCardVisible);
	return { goalVisible: goal && showGoal, todoVisible };
}

interface DockFrameProps {
	island: ReactNode;
	children: ReactNode;
}

function DockRoot({ island, children }: DockFrameProps) {
	const { focusedCard } = useWorkspaceDockFocus();
	// Beside the open panel the todo peek steps aside, but a card opened for editing stays (#48).
	const panelHolds = usePanelHoldsWork();
	return (
		<div
			className="flex flex-col gap-2 pb-2 empty:hidden"
			data-focused-card={focusedCard ?? undefined}
			data-panel-holds={panelHolds || undefined}
			data-workspace-dock
		>
			<PanelErrorBoundary>{island}</PanelErrorBoundary>
			{children}
		</div>
	);
}

/** AskDockSlot finds this node on its first layout pass and keeps its height cap here as the cards arrive. */
export function DockFrame(props: DockFrameProps) {
	useSubagentRosterPoll();
	return (
		<WorkspaceDockFocusProvider>
			<DockRoot {...props} />
		</WorkspaceDockFocusProvider>
	);
}
