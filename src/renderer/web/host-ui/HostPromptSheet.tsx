import { ConfirmSheet } from "./ConfirmSheet";
import { EditorSheet } from "./EditorSheet";
import { HostBrowserSheet } from "./HostBrowserSheet";
import type { HostPrompt } from "./host-ui-store";
import { InstallSheet } from "./InstallSheet";
import { ModelsConfigSheet } from "./ModelsConfigSheet";
import { PathActionsSheet } from "./PathActionsSheet";
import { SaveImageSheet } from "./SaveImageSheet";

export default function HostPromptSheet({
	prompt,
	open,
	onSettled,
}: {
	prompt: HostPrompt;
	open: boolean;
	onSettled: () => void;
}) {
	switch (prompt.kind) {
		case "openPath":
		case "revealPath":
			return <PathActionsSheet onSettled={onSettled} open={open} prompt={prompt} />;
		case "browse":
			return (
				<HostBrowserSheet
					defaultPath={prompt.defaultPath}
					filters={prompt.filters}
					host={prompt.host}
					mode={prompt.mode}
					onDone={paths => {
						prompt.resolve(paths);
						onSettled();
					}}
					open={open}
					title={prompt.title}
				/>
			);
		case "saveImage":
			return <SaveImageSheet onSettled={onSettled} open={open} prompt={prompt} />;
		case "editor":
			return <EditorSheet onSettled={onSettled} open={open} prompt={prompt} />;
		case "models":
			return <ModelsConfigSheet onSettled={onSettled} open={open} prompt={prompt} />;
		case "quit":
		case "update":
			return <ConfirmSheet onSettled={onSettled} open={open} prompt={prompt} />;
		case "install":
			return <InstallSheet onSettled={onSettled} open={open} prompt={prompt} />;
	}
}
