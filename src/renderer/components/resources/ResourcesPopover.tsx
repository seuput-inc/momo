/**
 * The status bar's Resources popover (Orca's status-bar resource manager and workspace storage, stablyai/orca
 * `components/status-bar/{resources,workspace-storage}/*` at d75eb51c, MIT; re-implemented): a Memory tab and a
 * Storage tab over this computer's work. Its own chunk, loaded on the first open, so neither the status bar's chunk
 * nor the phone's first screen carries it. One body, so a right-sidebar panel can mount it later as it is.
 */
import { useState } from "react";
import { useT } from "../../lib/i18n";
import { Tabs } from "../common";
import { ConfirmingContext } from "./confirming";
import { MemoryPane } from "./MemoryPane";
import { StoragePane } from "./StoragePane";

export type ResourcesTab = "memory" | "storage";

const noop = () => {};

/** The tab the popover opened on last, for its next open in this window. */
let lastTab: ResourcesTab = "memory";

export default function ResourcesPopover({ onConfirming }: { onConfirming?: (confirming: boolean) => void }) {
	const t = useT();
	const [tab, setTab] = useState<ResourcesTab>(lastTab);
	return (
		<div
			className="flex max-h-[min(70vh,560px)] w-[min(calc(100vw-2.5rem),21rem)] flex-col gap-2"
			data-resources-popover
		>
			<Tabs
				activeId={tab}
				ariaLabel={t("statusBar.resources")}
				compact
				itemIdAttr="data-resources-tab"
				onChange={id => {
					lastTab = id as ResourcesTab;
					setTab(lastTab);
				}}
				tabs={[
					{ id: "memory", label: t("resources.tab.memory") },
					{ id: "storage", label: t("resources.tab.storage") },
				]}
				variant="segmented"
			/>
			<ConfirmingContext.Provider value={onConfirming ?? noop}>
				<div className="min-h-0 flex-1 overflow-y-auto">{tab === "memory" ? <MemoryPane /> : <StoragePane />}</div>
			</ConfirmingContext.Provider>
		</div>
	);
}
