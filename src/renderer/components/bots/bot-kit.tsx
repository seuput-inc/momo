/**
 * The pieces the bot surfaces repeat: an action's busy state and failure toast, a list's "Show N more", a row's
 * leading icon, and opening a worker's session. The dialogs' own are in `bot-form.tsx`.
 */
import type { LucideIcon } from "lucide-react";
import { useState } from "react";
import type { BotWorker } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button } from "../common";

/** A `.catch` that toasts the failure under `title`. */
export const toastFailure = (title: string) => (error: unknown) => toastError({ title, error });

/** An action's busy state: `run` holds it while `work` runs and toasts a failure under `failTitle` (undefined back). */
export function useBusy() {
	const [busy, setBusy] = useState(false);
	const run = async <T,>(work: () => Promise<T>, failTitle?: string): Promise<T | undefined> => {
		setBusy(true);
		try {
			return await work();
		} catch (error) {
			if (failTitle) toastError({ title: failTitle, error });
			return undefined;
		} finally {
			setBusy(false);
		}
	};
	return [busy, run] as const;
}

/** The first `limit` rows until "Show N more" (`more`, drawn while some are left out) shows them all. */
export function useShowMore<T>(rows: readonly T[], limit: number, className = "self-start") {
	const t = useT();
	const [all, setAll] = useState(false);
	const shown = all ? rows : rows.slice(0, limit);
	const more = rows.length > shown.length && (
		<Button className={className} onClick={() => setAll(true)} size="sm" variant="ghost">
			{t("bots.showMore", { count: rows.length - shown.length })}
		</Button>
	);
	return { shown, more };
}

/** A row's leading icon at the row's size, muted. */
export function RowIcon({
	icon: Icon,
	className = "text-(--sc-text-muted)",
}: {
	icon: LucideIcon;
	className?: string;
}) {
	return <Icon aria-hidden className={`size-(--sc-icon-md) ${className}`} />;
}

/** Whether a worker's session can open here: its tab, or its saved file. */
export const workerOpens = (worker: BotWorker) =>
	Boolean(worker.tabId) || worker.session.includes("/") || worker.session.includes("\\");

/** Open a worker's session: its tab while one holds it, else its saved file. */
export function openWorker(worker: BotWorker): void {
	useUiStore.getState().closeDestination();
	const tabs = useTabsStore.getState();
	if (worker.tabId) void tabs.switchTab(worker.tabId).catch(() => {});
	else if (workerOpens(worker))
		void tabs.openTab({ cwd: worker.cwd, sessionPath: worker.session, kind: "agent" }).catch(() => {});
}
