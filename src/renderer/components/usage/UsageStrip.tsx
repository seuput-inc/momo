import { ChevronRight } from "lucide-react";
import { useRef, useState } from "react";
import { useUsageOverviewFeed } from "../../hooks/use-usage-overview";
import { useT } from "../../lib/i18n";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { Button, Popover } from "../common";
import { UsagePanel, UsageRefresh } from "./UsagePanel";
import { UsageSummary } from "./UsageSummary";

export function UsageStrip({ sidebar = false }: { sidebar?: boolean }) {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	useUsageOverviewFeed();
	const close = () => {
		setOpen(false);
		useUsageOverviewStore.getState().openDetail(null);
	};
	return (
		<>
			<Button
				aria-expanded={open}
				aria-haspopup="dialog"
				aria-label={t("usageView.stripLabel")}
				className={
					sidebar
						? "h-8! w-full min-w-0 justify-start! px-1 text-sc-xs"
						: "h-5 min-w-0 px-1 text-sc-xs font-normal text-(--sc-text-muted)"
				}
				data-status-usage={sidebar ? undefined : true}
				data-sidebar-usage-toggle={sidebar || undefined}
				onClick={() => (open ? close() : setOpen(true))}
				ref={anchor}
				size="sm"
				variant="ghost"
			>
				<UsageSummary />
				{sidebar && <ChevronRight aria-hidden className="ml-auto shrink-0 size-(--sc-icon-sm)" />}
			</Button>
			{!sidebar && <UsageRefresh />}
			<Popover
				anchorRef={anchor}
				ariaLabel={t("usageView.title")}
				className="omp-status-usage-popover bg-(--sc-surface-popover) p-2 backdrop-blur-none"
				onClose={close}
				open={open}
				placement="top-start"
			>
				<UsagePanel onNavigate={close} />
			</Popover>
		</>
	);
}
