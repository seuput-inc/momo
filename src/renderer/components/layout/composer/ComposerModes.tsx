/** Goal settings open only on an explicit request from the palette, app menu, goal dock or work board. */

import { Suspense } from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { Modal } from "../../common";

const GoalModeConfig = lazyChunk(() =>
	import("../../modes/ModeConfig").then(module => ({ default: module.GoalModeConfig })),
);

export function ComposerModes() {
	const t = useT();
	const tabId = useRuntimeTabId();
	const focused = useTabsStore(s => tabId === null || tabId === s.activeTabId);
	const open = useUiStore(s => s.modesOpen) && focused;
	const close = useUiStore(s => s.closeModes);
	return (
		<Modal open={open} onClose={close} title={t("input.modes.title")} size="sm">
			<div className="flex flex-col gap-2 break-keep" data-composer-modes-section>
				<Suspense fallback={null}>
					<GoalModeConfig />
				</Suspense>
			</div>
		</Modal>
	);
}
