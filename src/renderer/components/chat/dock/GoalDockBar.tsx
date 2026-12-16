import { Pause, Pencil, Play, Target, Trash2 } from "lucide-react";
import { useState } from "react";
import { useTabGuard } from "../../../hooks/use-tab-guard";
import { useDisplayPreference } from "../../../lib/display-preferences";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { isLiveAutopilot, useAutopilotStore } from "../../../stores/autopilot";
import { type SessionStore, useSessionStore } from "../../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../../stores/session-runtime-context";
import { toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { AutopilotDockRow } from "../../autopilot/AutopilotDockRow";
import { IconButton, Spinner } from "../../common";

type GoalAction = "pause" | "resume" | "drop";

/** Compact, persistent control strip for the session's active goal. */
export function GoalDockBar() {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const sessionStore = sessionRuntimeStore<SessionStore>(tabId, "session") ?? useSessionStore;
	const goal = useSessionStore(state => state.goal);
	const goalState = useSessionStore(state => state.goalState);
	const openModes = useUiStore(state => state.openModes);
	const [busy, setBusy] = useState<GoalAction | null>(null);
	const { capture, isActive } = useTabGuard();
	const autopilot = useAutopilotStore(isLiveAutopilot);
	const showGoal = useDisplayPreference("goalStatusInFooter");

	if (!goal) return null;
	// An Autopilot run is a Goal underneath; its own strip replaces this one (pausing or dropping here would fight it).
	if (autopilot) return <AutopilotDockRow />;
	if (!showGoal) return null;

	const paused = goalState?.status === "paused";
	const objective = goal.objective?.trim() || t("input.goal.label");

	const runAction = async (action: GoalAction) => {
		if (busy) return;
		const origin = capture();
		if (!origin) return;
		setBusy(action);

		try {
			const response = await rpc.setGoal({ action });
			if (!isActive(origin)) return;
			if (!response.success) {
				toastError({ title: t("dock.goal.actionFailed"), error: response });
				return;
			}
			if (action === "drop") sessionStore.setState({ goal: null, goalState: null });
			else sessionStore.setState({ goalState: { status: action === "pause" ? "paused" : "active" } });
		} catch (cause) {
			if (!isActive(origin)) return;
			toastError({ title: t("dock.goal.actionFailed"), error: cause });
		} finally {
			setBusy(null);
		}
	};

	return (
		<div
			className="flex min-w-0 items-center gap-2 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-elevated) py-0.5 pr-1 pl-2"
			data-goal-dock=""
		>
			<Target aria-hidden="true" className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
			<span className="shrink-0 text-sc-sm font-medium text-(--sc-text)">
				{paused ? t("dock.goal.paused") : t("dock.goal.active")}
			</span>
			<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text-secondary)" title={objective}>
				{objective}
			</span>
			<IconButton
				disabled={busy !== null}
				icon={
					busy === "pause" || busy === "resume" ? (
						<Spinner inheritColor size="sm" spin />
					) : paused ? (
						<Play />
					) : (
						<Pause />
					)
				}
				label={paused ? t("modesPanel.goal.resume") : t("modesPanel.goal.pause")}
				onClick={() => void runAction(paused ? "resume" : "pause")}
				size="sm"
			/>
			<IconButton
				disabled={busy !== null}
				icon={<Pencil />}
				label={t("dock.goal.edit")}
				onClick={() => openModes("goal")}
				size="sm"
			/>
			<IconButton
				className="hover:text-(--sc-danger)"
				disabled={busy !== null}
				icon={<Trash2 />}
				label={t("modesPanel.goal.drop")}
				loading={busy === "drop"}
				onClick={() => void runAction("drop")}
				size="sm"
			/>
		</div>
	);
}
