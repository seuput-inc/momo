/**
 * What the desktop status bar holds (the owner's decision of 25 Nov 2026): the registered accounts' usage
 * (`usage/UsageStrip.tsx`) whose click opens the usage popover (its desktop home: a phone or tablet page keeps it in
 * the sidebar footer), Resources (memory and disk per workspace and chat, read only; its
 * popover is a chunk of its own, `resources/ResourcesPopover.tsx`), the paired computers' link, and an app update on
 * its way. Each item
 * hides from the bar's own context menu (right click, Shift+F10), never in Settings (`sidebarFolds.statusHidden`,
 * device-local). Its own chunk, so the phone's first screen, which has no status bar, never loads it.
 */
import { ArrowUpCircle, HardDrive, MemoryStick, MonitorSmartphone } from "lucide-react";
import { type KeyboardEvent, type MouseEvent, Suspense, useRef, useState } from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { usePairedHosts } from "../../../stores/remote";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { useUiStore } from "../../../stores/ui";
import { useUpdaterStore } from "../../../stores/updater";
import { anchorFromEvent, Button, ContextMenu, type ContextMenuAnchor, Popover, StatusDot } from "../../common";
import { UsageStrip } from "../../usage/UsageStrip";
import { SessionUsage } from "../SessionUsage";

const STATUS_ITEMS = ["usage", "resources", "link", "update", "session"] as const;
type StatusItem = (typeof STATUS_ITEMS)[number];

const ITEM_LABEL_KEY: Record<StatusItem, string> = {
	usage: "sidebar.pin.usage",
	resources: "statusBar.resources",
	link: "statusBar.link",
	update: "statusBar.update",
	session: "sessionStatus.title",
};

const SEGMENT = "h-5 gap-1 rounded-(--sc-radius-sm) px-1.5 text-sc-xs font-normal text-(--sc-text-muted)";

const ResourcesPopover = lazyChunk(() => import("../../resources/ResourcesPopover"));

/** Memory and disk per workspace and chat (read only): the popover loads its chunk on the first open. */
function ResourcesItem() {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	// A confirm of the popover's (Remove, Sleep, End) shows over everything: the popover hides meanwhile, staying mounted.
	const [confirming, setConfirming] = useState(false);
	return (
		<>
			<Button
				aria-expanded={open}
				aria-haspopup="dialog"
				className={SEGMENT}
				data-status-resources
				onClick={() => setOpen(!open)}
				ref={anchor}
				size="sm"
				title={t("statusBar.resources.tooltip")}
				variant="ghost"
			>
				<MemoryStick aria-hidden className="size-(--sc-icon-sm)" />
				<HardDrive aria-hidden className="size-(--sc-icon-sm)" />
				<span>{t("statusBar.resources")}</span>
			</Button>
			<Popover
				anchorRef={anchor}
				ariaLabel={t("statusBar.resources")}
				// A dense list reads on the opaque raised surface, not the floating glass (the page would show through).
				className={cx(
					"w-[min(26rem,calc(100vw-1rem))] bg-(--sc-surface-popover) p-2 backdrop-blur-none",
					confirming && "invisible",
				)}
				onClose={() => {
					if (!confirming) setOpen(false);
				}}
				open={open}
				placement="top-end"
			>
				<Suspense fallback={null}>
					{open && <ResourcesPopover onClose={() => setOpen(false)} onConfirming={setConfirming} />}
				</Suspense>
			</Popover>
		</>
	);
}

/** The paired computers: how many are connected, a dot for the worst link; Settings › Connections on a click. */
function LinkItem() {
	const t = useT();
	const hosts = usePairedHosts();
	if (hosts.length === 0) return null;
	const online = hosts.filter(host => host.state === "online").length;
	const tone = online === hosts.length ? "success" : online === 0 ? "danger" : "warning";
	// The bar shows the icon, the dot and the count alone; the words stay in the tooltip and for assistive tech.
	const described = [
		t("statusBar.link.count", { online, total: hosts.length }),
		...hosts.map(host => `${host.name}: ${t(`statusBar.link.${host.state === "online" ? "on" : "off"}`)}`),
	];
	return (
		<Button
			aria-label={described.join(", ")}
			className={SEGMENT}
			data-status-link={tone}
			icon={<MonitorSmartphone />}
			onClick={() => useUiStore.getState().openSettings("connections:remote")}
			size="sm"
			title={described.join("\n")}
			variant="ghost"
		>
			<StatusDot decorative tone={tone} />
			<span className="font-mono tabular-nums">
				{online}/{hosts.length}
			</span>
		</Button>
	);
}

/** An app update on its way or ready: its version; Settings › Updates on a click (the sidebar's card acts on it). */
function UpdateItem() {
	const t = useT();
	const status = useUpdaterStore(s => s.status);
	if (status.state !== "available" && status.state !== "downloading" && status.state !== "downloaded") return null;
	return (
		<Button
			className={SEGMENT}
			data-status-update={status.state}
			icon={<ArrowUpCircle />}
			onClick={() => useUiStore.getState().openSettings("updates")}
			size="sm"
			variant="ghost"
		>
			{t(status.state === "downloaded" ? "statusBar.update.ready" : "statusBar.update.coming", {
				version: status.version,
			})}
		</Button>
	);
}

export function StatusBarSegments({ sessionStats }: { sessionStats: boolean }) {
	const t = useT();
	const hidden = useSidebarFolds(s => s.statusHidden);
	const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
	const openMenu = (event: MouseEvent) => {
		event.preventDefault();
		setMenu(anchorFromEvent(event));
	};
	const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
		if (event.key !== "ContextMenu" && !(event.key === "F10" && event.shiftKey)) return;
		event.preventDefault();
		const rect = event.currentTarget.getBoundingClientRect();
		setMenu({ x: rect.left || 8, y: rect.top || 8 });
	};
	return (
		<div className="flex min-w-0 flex-1 items-center gap-3" onContextMenu={openMenu} onKeyDown={onKeyDown}>
			{hidden.usage !== true && <UsageStrip />}
			{sessionStats && hidden.session !== true && <SessionUsage inFooter />}
			<span className="flex-1" />
			{hidden.resources !== true && <ResourcesItem />}
			{hidden.link !== true && <LinkItem />}
			{hidden.update !== true && <UpdateItem />}
			{menu && (
				<ContextMenu
					ariaLabel={t("statusBar.menu")}
					items={STATUS_ITEMS.filter(item => sessionStats || item !== "session").map(item => ({
						id: `status-${item}`,
						label: t(ITEM_LABEL_KEY[item]),
						checked: hidden[item] !== true,
						onSelect: () => {
							setMenu(null);
							useSidebarFolds.getState().setStatusHidden(item, hidden[item] !== true);
						},
					}))}
					onClose={() => setMenu(null)}
					x={menu.x}
					y={menu.y}
				/>
			)}
		</div>
	);
}
