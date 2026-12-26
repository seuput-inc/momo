/**
 * The dialogs only the person opens (a key, a menu, a button), in their own chunk rather than with the first screen:
 * each renders nothing until its store opens it and listens for nothing while closed, so App mounts them at once on
 * the desktop and on a paired web page once its first screen settled or at the first touch or key. Dialogs main or an
 * agent opens (asks, plan approval, worktree prompts, SSH prompts) stay in App.
 */
import { useUiStore } from "../../stores/ui";
import { BotDialogs } from "../bots/BotDialogs";
import { SessionInfoSheet } from "../insights/SessionInfoSheet";
import { RemoteFolderPickerHost } from "../remote/RemoteFolderPicker";
import { ActiveToolsDialog } from "./ActiveToolsDialog";
import { BranchPickerDialog } from "./BranchPickerDialog";
import { BtwDialog } from "./BtwDialog";
import { CommandPalette } from "./CommandPalette";
import { CopySelectorDialog } from "./CopySelectorDialog";
import { ForceToolDialog } from "./ForceToolDialog";
import { HandoffDialog } from "./HandoffDialog";
import { LiveVoiceDialog } from "./LiveVoiceDialog";
import { ModelPicker } from "./ModelPicker";
import { QuickOpenDialog } from "./QuickOpenDialog";
import { RenameSessionDialog } from "./RenameSessionDialog";
import { SessionPickerDialog } from "./SessionPickerDialog";
import { SessionSwitchDialog } from "./SessionSwitchDialog";
import { ShareSessionDialog } from "./ShareSessionDialog";
import { TabOverviewDialog } from "./TabOverviewDialog";
import { WorkspaceDialog } from "./WorkspaceDialog";
import { WorktreeCloseDialog } from "./WorktreeCloseDialog";
import { WorktreeDialog } from "./WorktreeDialog";

export function OnDemandDialogs() {
	const workspaceIntent = useUiStore(state => state.projectPickerIntent);
	return (
		<>
			<CommandPalette />
			<BtwDialog />
			<ModelPicker />
			<RemoteFolderPickerHost />
			<RenameSessionDialog />
			<WorktreeDialog />
			<WorktreeCloseDialog />
			<SessionPickerDialog />
			<QuickOpenDialog />
			<TabOverviewDialog />
			<SessionSwitchDialog />
			<BranchPickerDialog />
			<LiveVoiceDialog />
			<CopySelectorDialog />
			<ActiveToolsDialog />
			<ShareSessionDialog />
			<SessionInfoSheet />
			<ForceToolDialog />
			<HandoffDialog />
			<BotDialogs />
			<WorkspaceDialog
				intent={workspaceIntent ?? "switch"}
				onClose={() => useUiStore.getState().closeProjectPicker()}
				open={workspaceIntent !== null}
				thisDevice={workspaceIntent === "new-session"}
			/>
		</>
	);
}
