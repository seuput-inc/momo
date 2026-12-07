import { Activity, ChevronLeft, ChevronRight, HardDrive, RefreshCw, Settings, Terminal } from "lucide-react";
import { useEffect, useState } from "react";
import type { SpaceState } from "../../../shared/ipc-types";
import { formatAgo, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useUiStore } from "../../stores/ui";
import { Button, IconButton, Tabs } from "../common";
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
		<div className="flex max-h-[min(76vh,600px)] w-full flex-col gap-2" data-resources-popover>
			<div className="flex items-center gap-1 border-b border-(--sc-line) pb-1">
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
									{
										id: "memory",
										label: t("statusBar.resources"),
										leading: <Activity className="size-(--sc-icon-sm)" />,
									},
									{ id: "pty", label: "PTY", leading: <Terminal className="size-(--sc-icon-sm)" /> },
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
						<IconButton
							size="sm"
							label={t("autoCleanup.title")}
							icon={<Settings />}
							onClick={() => {
								onClose?.();
								useUiStore.getState().openSettings("updates:setting-auto-cleanup");
							}}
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
			{main && (
				<div className="flex items-center gap-1 border-t border-(--sc-line) pt-1 text-sc-xs">
					<Button
						size="sm"
						variant="ghost"
						className="shrink-0 gap-0.5 font-medium"
						type="button"
						data-resource-cleanup-link
						onClick={() => setView("cleanup")}
					>
						{t("resources.cleanupLink")}
						<ChevronRight className="size-(--sc-icon-sm)" />
					</Button>
					{view === "memory" && (
						<>
							<span
								className="ml-auto min-w-0 truncate text-(--sc-text-muted)"
								data-resources-storage-line
								title={
									analysis ? `${t("resources.tab.storage")} · ${formatAgo(analysis.scannedAt)}` : undefined
								}
							>
								<HardDrive
									aria-label={t("resources.tab.storage")}
									className="mr-1 inline size-(--sc-icon-sm) align-[-2px]"
								/>
								<span className="font-mono tabular-nums text-(--sc-text-secondary)">
									{space?.scanning
										? t("resources.storage.scanning")
										: analysis
											? formatBytes(analysis.totalBytes)
											: space
												? t("resources.notScanned")
												: "—"}
								</span>
							</span>
							<Button className="shrink-0" size="sm" variant="ghost" onClick={() => storage(true)}>
								{t("resources.scan")}
							</Button>
							<Button
								className="shrink-0"
								size="sm"
								variant="ghost"
								data-resources-tab="storage"
								onClick={() => storage(false)}
							>
								{t("resources.review")}
							</Button>
						</>
					)}
				</div>
			)}
		</div>
	);
}
