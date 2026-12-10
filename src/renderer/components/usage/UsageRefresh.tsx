import { RefreshCw } from "lucide-react";
import { useUsageRead } from "../../hooks/use-usage-reports";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { IconButton } from "../common";

/** Re-reads usage: the focused tab's omp probes its providers again, then the core's overview is read. Spins while it works. */
export function UsageRefresh() {
	const t = useT();
	const refreshing = useUsageOverviewStore(s => s.refreshing);
	const readTab = useUsageRead();
	return (
		<IconButton
			data-usage-refresh
			disabled={refreshing}
			icon={
				<span
					className={cx("inline-flex", refreshing && "animate-spin")}
					data-usage-refreshing={refreshing || undefined}
				>
					<RefreshCw className="size-(--sc-icon-sm)" />
				</span>
			}
			label={t("usageView.refresh")}
			onClick={() => void useUsageOverviewStore.getState().refresh(readTab)}
			size="sm"
		/>
	);
}
