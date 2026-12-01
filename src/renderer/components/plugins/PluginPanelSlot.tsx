/**
 * The side panel's `plugin` view: an approved plugin panel (`src/shared/plugin-ui.ts`), drawn by its own chunk
 * (`PluginPanelView.tsx`, the A2UI engine). It mounts only while the tab's listing approves the panel: a panel that
 * was declined, held by an update, turned off or removed shows an empty state instead, never the plugin's surface.
 */
import { Puzzle } from "lucide-react";
import { Suspense } from "react";
import { lazyChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { isApproved, usePluginUi } from "../../stores/plugin-ui";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import type { PanelPlugin } from "../../stores/ui";
import { EmptyState, SkeletonRows } from "../common";

const PluginPanelView = lazyChunk(() => import("./PluginPanelView"));

export function PluginPanelSlot({ panel }: { panel: PanelPlugin | null }) {
	const t = useT();
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const contributions = usePluginUi(rpc, tabId ?? "active");
	if (!panel || !isApproved(contributions, panel))
		return <EmptyState icon={<Puzzle />} size="row" title={t("pluginUi.panel.unavailable")} />;
	return (
		<Suspense fallback={<SkeletonRows label={t("common.loading")} widths={[60, 44, 70]} />}>
			<PluginPanelView key={`${panel.plugin}:${panel.id}`} panel={panel} />
		</Suspense>
	);
}
