/**
 * What the Insights toolbar and the stats page share: the range, and the sync that fills the page. A quiet sync runs
 * when the stats come on screen and again for another machine; `refreshKey` moves after each sync so the open section
 * reads again, `stopped` says the stats server is down for good.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { useT } from "../../lib/i18n";
import { runStatsSync } from "../../lib/stats-sync";
import { toast, toastError } from "../../stores/toast";
import type { StatsRange } from "./shared";

export interface StatsDashboard {
	range: StatsRange;
	setRange: (range: StatsRange) => void;
	refreshKey: number;
	syncing: boolean;
	stopped: boolean;
	sync: () => void;
}

/** `active`: the stats are on screen and their machine can answer. */
export function useStatsDashboard(device: string | undefined, active: boolean): StatsDashboard {
	const t = useT();
	const [range, setRange] = useState<StatsRange>("24h");
	const [refreshKey, setRefreshKey] = useState(0);
	const [syncing, setSyncing] = useState(false);
	// The machine whose server is down, so another one is not called stopped before it was asked.
	const [stoppedOn, setStoppedOn] = useState<string | null>(null);
	const machine = device ?? "";
	/** The run whose end stops the button's spinner: the latest one, none after the page left. */
	const latest = useRef(0);

	const run = useCallback(
		async (quiet: boolean) => {
			const mine = ++latest.current;
			setSyncing(true);
			try {
				const outcome = await runStatsSync(path => window.omp.stats.fetch(path, undefined, device));
				if (outcome.kind === "stopped") {
					// The page itself says so; a toast would repeat it in raw form.
					setStoppedOn(machine);
					return;
				}
				setStoppedOn(null);
				if (outcome.kind === "unavailable") {
					// Server still booting: the sections show a loading state and recover on
					// their own, so the quiet auto-sync must not alarm the user.
					if (!quiet) toast({ variant: "warning", title: t("stats.syncFailed"), message: t("stats.starting") });
					return;
				}
				if (outcome.kind === "error") {
					// The quiet sync stays silent: the section below shows its own error state.
					if (!quiet) toastError({ title: t("stats.syncFailed"), error: outcome.message });
					return;
				}
				if (!quiet) {
					toast(
						outcome.kind === "done"
							? {
									variant: "success",
									title: t("stats.syncDone"),
									message: t("stats.syncDetail", { messages: outcome.processed, files: outcome.files }),
								}
							: { variant: "info", title: t("stats.sync"), message: t("stats.syncBackground") },
					);
				}
				setRefreshKey(key => key + 1);
			} catch (error) {
				if (!quiet) toastError({ title: t("stats.syncFailed"), error });
			} finally {
				if (latest.current === mine) setSyncing(false);
			}
		},
		[device, machine, t],
	);

	// Quiet auto-sync once per time the page shows a machine's stats (no toast spam, not again on a language switch).
	// biome-ignore lint/correctness/useExhaustiveDependencies: fires when the stats of a machine come on screen only.
	useEffect(() => {
		if (!active) return;
		void run(true);
		return () => {
			latest.current++;
			setSyncing(false);
		};
	}, [active, device]);

	return {
		range,
		setRange,
		refreshKey,
		syncing,
		stopped: stoppedOn === machine,
		sync: () => void run(false),
	};
}
