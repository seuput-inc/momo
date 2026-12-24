import { useMemo } from "react";
import { SessionRuntimeProvider, useRuntimeTabId, useTabSessionRuntime } from "../../../stores/session-runtime-context";
import { A2uiSurface } from "../../common/A2uiSurface";
import { ViewerLoading } from "./viewer-chrome";

/**
 * Model3DView is the single lazy entry to Model3DViewer and three.js. It checks WebGL,
 * reads the model and its side files with the tab's fs.readBinary, and owns texture
 * URLs and stage disposal. A blob URL here would lose the base directory for textures.
 */
export function Model3DFileView({ path, tabId }: { path: string; tabId: string | undefined }) {
	const current = useRuntimeTabId();
	const owner = useTabSessionRuntime(tabId ?? null);
	const messages = useMemo(
		() => [
			{
				version: "1.0",
				createSurface: { surfaceId: "file_model" },
			},
			{
				version: "1.0",
				updateComponents: {
					surfaceId: "file_model",
					// The catalog decodes the path as a Markdown destination once.
					components: [{ id: "root", component: "Model3D", url: encodeURIComponent(path) }],
				},
			},
		],
		[path],
	);
	const model = (
		<div className="h-full overflow-hidden [container-type:size]" data-viewer="model3d">
			<A2uiSurface
				className="[&_[data-a2ui-model3d-frame]]:h-[100cqh]! [&_[data-a2ui-model3d-frame]]:max-h-none [&_[data-a2ui-model3d-frame]]:border-0"
				fallback={<ViewerLoading />}
				key={`${tabId ?? ""}\0${path}`}
				messages={messages}
			/>
		</div>
	);
	if (!tabId || current === tabId) return model;
	return owner ? <SessionRuntimeProvider runtime={owner}>{model}</SessionRuntimeProvider> : <ViewerLoading />;
}
