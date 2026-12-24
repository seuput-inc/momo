/**
 * The side panel's views, one per `PanelTab`, plus a subagent's transcript. A chunk of its own (about half a
 * megabyte of the eager bundle): PanelContainer loads it lazily, at once on the desktop and in an idle moment on a
 * paired web page, so a phone neither downloads nor parses the terminal, preview, changes and files views before its
 * first screen.
 */
import { useInspectorBot } from "../../hooks/use-chat-inspector";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import type { PanelPlugin, PanelSubagent, PanelView as PanelViewId } from "../../stores/ui";
import { LiveAgents } from "../agents/LiveAgents";

// The docked column travels with the views (PanelContainer loads both at once): a phone never docks the panel.
export { PanelDockControls } from "./PanelDock";
export { PanelStrip } from "./PanelStrip";

import { BotChats } from "../bots/BotChats";
import { BotInspectorHome } from "../bots/BotInspectorHome";
import { BotSettings } from "../bots/BotSettings";
import { RoomPanel } from "../bots/rooms/RoomPanel";
import { EmptyState, ErrorDetail, SkeletonRows } from "../common";
import { DiffPanel } from "../panels/DiffPanel";
import { FilesPanel } from "../panels/FilesPanel";
import { PreviewPanel } from "../panels/PreviewPanel";
import { SubagentPanel } from "../panels/SubagentPanel";
import { BranchPullRequest } from "../panels/scm/BranchPullRequest";
import { useBranchList } from "../panels/scm/use-branch-list";
import { TerminalPanel } from "../panels/TerminalPanel";
import { WorkSummaryPanel } from "../panels/WorkSummaryPanel";
import { PluginPanelSlot } from "../plugins/PluginPanelSlot";

export interface PanelViewProps {
	panelTab: PanelViewId;
	subagent: PanelSubagent | null;
	/** The plugin panel `plugin` shows; absent where the caller shows none. */
	plugin?: PanelPlugin | null;
}

function WorkspaceChecks() {
	const t = useT();
	const { list, error } = useBranchList(useTabRpc(), true);
	if (error) return <ErrorDetail error={error} />;
	if (!list) return <SkeletonRows label={t("common.loading")} widths={[70, 56, 64]} />;
	const current = list.find(branch => branch.current);
	return current ? (
		<BranchPullRequest branch={current.name} standalone />
	) : (
		<EmptyState title={t("diffPanel.pr.none")} />
	);
}

export function PanelView({ panelTab, subagent, plugin = null }: PanelViewProps) {
	const bot = useInspectorBot();
	return (
		<>
			{panelTab === "work" && <WorkSummaryPanel />}
			{panelTab === "terminal" && <TerminalPanel />}
			{panelTab === "preview" && <PreviewPanel />}
			{panelTab === "diff" && <DiffPanel />}
			{panelTab === "files" && <FilesPanel />}
			{panelTab === "agents" && <LiveAgents />}
			{panelTab === "checks" && <WorkspaceChecks />}
			{panelTab === "bot-home" && bot && <BotInspectorHome bot={bot} />}
			{/* The bot page's Chats and Settings, as its tabs show them; each scrolls inside the panel. */}
			{(panelTab === "bot-chats" || panelTab === "bot-settings") && bot && (
				<div className="min-h-0 min-w-0 flex-1 overflow-auto" data-inspector-bot-view={panelTab}>
					{panelTab === "bot-chats" ? <BotChats bot={bot} /> : <BotSettings bot={bot} />}
				</div>
			)}
			{(panelTab === "room-items" || panelTab === "room-members") && <RoomPanel view={panelTab} />}
			{panelTab === "subagent" && <SubagentPanel subagent={subagent} />}
			{panelTab === "plugin" && <PluginPanelSlot panel={plugin} />}
		</>
	);
}
