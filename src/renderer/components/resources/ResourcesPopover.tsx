import { Activity, ChevronLeft, ChevronRight, Ellipsis, RefreshCw, Terminal } from "lucide-react";
import { useEffect, useState } from "react";
import type { SpaceState } from "../../../shared/ipc-types";
import { formatAgo, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useUiStore } from "../../stores/ui";
import { Button, IconButton, MenuButton, Tabs } from "../common";
import { CleanupSection } from "./CleanupSection";
import { ConfirmingContext } from "./confirming";
import { MemoryPane } from "./MemoryPane";
import { StoragePane } from "./StoragePane";

type View = "memory" | "pty" | "storage" | "cleanup";
let lastTab: "memory" | "pty" = "memory";
const noop = () => {};

export default function ResourcesPopover({
	onConfirming,
	onClose,
}: {
	onConfirming?: (confirming: boolean) => void;
	/** A row took the person to its tab or terminal. */
	onClose?: () => void;
}) {
	const t = useT();
	const [view, setView] = useState<View>(lastTab);
	const [refresh, setRefresh] = useState(0);
	const [space, setSpace] = useState<SpaceState | null>(null);
	const [scan, setScan] = useState(false);
	// biome-ignore lint/correctness/useExhaustiveDependencies: refresh requests a fresh storage summary.
	useEffect(() => {
		if (view !== "memory" && view !== "cleanup") return;
		let active = true,
			timer: ReturnType<typeof setTimeout>;
		const read = async () => {
			try {
				const state = await window.omp.sessions.use({ space: true });
				if (active) {
					setSpace(state);
					if (state.scanning) timer = setTimeout(read, 2000);
				}
			} catch {
				if (active) setSpace(null);
			}
		};
		void read();
		return () => {
			active = false;
			clearTimeout(timer);
		};
	}, [view, refresh]);
	const storage = (scan: boolean) => {
		setScan(scan);
		setView("storage");
	};
	const main = view === "memory" || view === "pty";
	const analysis = space?.snapshot?.analysis;
	return (
		<div
			className="flex max-h-[min(76vh,600px)] w-[min(calc(100vw-2.5rem),26rem)] flex-col gap-2"
			data-resources-popover
		>
			<div className="flex items-center gap-1 border-b border-(--sc-border-subtle) pb-1">
				{main ? (
					<>
						<div className="flex-1">
							<Tabs
								activeId={view}
								ariaLabel={t("statusBar.resources")}
								compact
								itemIdAttr="data-resources-tab"
								onChange={id => {
									lastTab = id === "pty" ? "pty" : "memory";
									setView(lastTab);
								}}
								tabs={[
									{ id: "memory", label: t("statusBar.resources"), leading: <Activity size={14} /> },
									{ id: "pty", label: "PTY", leading: <Terminal size={14} /> },
								]}
								variant="segmented"
							/>
						</div>
						<IconButton
							size="sm"
							label={t("common.refresh")}
							icon={<RefreshCw />}
							onClick={() => setRefresh(n => n + 1)}
						/>
						<MenuButton
							size="sm"
							align="end"
							label={t("resources.more")}
							icon={<Ellipsis />}
							items={[
								{ id: "cleanup", label: t("resources.cleanupLink"), onSelect: () => setView("cleanup") },
								{
									id: "automatic",
									label: t("autoCleanup.title"),
									onSelect: () => useUiStore.getState().openSettings("updates:setting-auto-cleanup"),
								},
							]}
						/>
					</>
				) : (
					<>
						<IconButton
							size="sm"
							data-resource-back
							label={t("resources.back")}
							icon={<ChevronLeft />}
							onClick={() => setView("memory")}
						/>
						<strong className="text-sc-sm">
							{t(view === "storage" ? "resources.tab.storage" : "resources.cleanupLink")}
						</strong>
					</>
				)}
			</div>
			<ConfirmingContext.Provider value={onConfirming ?? noop}>
				<div className="min-h-0 flex-1 overflow-y-auto">
					{main ? (
						<MemoryPane refresh={refresh} pty={view === "pty"} onNavigate={onClose} />
					) : view === "storage" ? (
						<StoragePane scanOnOpen={scan} />
					) : (
						<CleanupSection sizes={analysis?.worktrees ?? []} />
					)}
				</div>
			</ConfirmingContext.Provider>
			{view === "memory" && (
				<div className="flex flex-col border-t border-(--sc-border-subtle) text-sc-xs">
					<Button
						size="sm"
						variant="ghost"
						className="flex items-center justify-between! py-2 text-left font-medium"
						type="button"
						data-resource-cleanup-link
						onClick={() => setView("cleanup")}
					>
						{t("resources.cleanupLink")}
						<ChevronRight size={14} />
					</Button>
					<div className="flex items-center gap-2 border-t border-(--sc-border-subtle) pt-1">
						<div className="flex-1">
							<strong>{t("resources.tab.storage")}</strong>{" "}
							<span className="rounded bg-(--sc-surface-2) px-1 text-(--sc-text-muted)">
								{t("resources.beta")}
							</span>
							<div className="text-(--sc-text-muted)">
								{space?.scanning
									? t("resources.storage.scanning")
									: analysis
										? `${formatBytes(analysis.totalBytes)} · ${formatAgo(analysis.scannedAt)}`
										: space
											? t("resources.notScanned")
											: "—"}
							</div>
						</div>
						<Button size="sm" variant="ghost" onClick={() => storage(true)}>
							{t("resources.scan")}
						</Button>
						<Button size="sm" variant="ghost" data-resources-tab="storage" onClick={() => storage(false)}>
							{t("resources.review")}
						</Button>
					</div>
				</div>
			)}
		</div>
	);
}
