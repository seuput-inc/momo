/**
 * What a `Model3D` shows in its frame instead of the model: one muted line saying why, and a retry where one can help.
 * It is drawn by the catalog view (no WebGL, a path that is not a local file) and by the viewer (the file, the model's
 * format, a lost context), so it stays out of the viewer's three.js chunk.
 */

import { TriangleAlert } from "lucide-react";
import { Button } from "../../../components/common";
import { useT } from "../../i18n";
import type { ModelFailure } from "./model-files";

/** `lost`: the browser took the viewer's WebGL context back; drawing again needs a new one. */
export type Model3dFailure = ModelFailure | "lost";

const MESSAGES: Record<Model3dFailure, string> = {
	unreadable: "a2ui.model3d.unreadable",
	invalid: "a2ui.model3d.invalid",
	unsupported: "a2ui.model3d.unsupported",
	tooLarge: "ipcError.file_too_large",
	webgl: "a2ui.model3d.noWebgl",
	lost: "a2ui.model3d.lost",
};

export function Model3DFallback({ reason, onRetry }: { reason: Model3dFailure; onRetry?: () => void }) {
	const t = useT();
	return (
		<div
			className="absolute inset-0 flex flex-col items-center justify-center gap-2 px-4 text-center"
			data-a2ui-model3d-failed={reason}
			role="status"
		>
			<TriangleAlert aria-hidden className="size-(--sc-icon-lg) text-(--sc-text-muted)" />
			<p className="text-sc-sm text-(--sc-text-muted)">{t(MESSAGES[reason])}</p>
			{onRetry && (
				<Button onClick={onRetry} size="sm" variant="secondary">
					{t("common.retry")}
				</Button>
			)}
		</div>
	);
}
