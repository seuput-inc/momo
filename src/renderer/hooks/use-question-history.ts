import { useEffect, useMemo, useRef, useState } from "react";
import { parseItemsV2Reply } from "../../shared/items-v2";
import { type HistoryRow, type HistorySource, mergeHistory } from "../lib/question-history";
import { snapshotNs, snapshots } from "../lib/snapshot-cache";
import { usePairedHosts } from "../stores/remote";

/** Rows shown at first, and added by each "Show more". */
export const HISTORY_STEP = 20;
const CACHE_KEY = "inbox.history";
/** A burst of item changes reads the history once. */
const SETTLE_MS = 250;

type Rows = Pick<HistorySource, "rows" | "next">;

/** The newest rows a computer gave last: what is shown until it answers, and while it is away. */
function cached(device: string | null): Rows | undefined {
	const saved = snapshots().read<unknown>("panel", snapshotNs(device), CACHE_KEY)?.value;
	if (saved === undefined) return;
	try {
		const { history } = parseItemsV2Reply({ protocol: 2, action: "questionHistory" }, saved);
		return { rows: history, next: null };
	} catch {
		return;
	}
}

/** Reads on from `from` (the start without one) until `count` rows or the oldest. */
async function readRows(device: string | null, count: number, from?: Rows): Promise<Rows> {
	const request = { protocol: 2, action: "questionHistory" } as const;
	let { rows, next }: Rows = from ?? { rows: [], next: null };
	do {
		const asked = next ? { ...request, before: next } : request;
		const page = parseItemsV2Reply(asked, await window.omp.bots.itemsV2(device, asked));
		rows = [...rows, ...page.history];
		next = page.next;
	} while (next && rows.length < count);
	return { rows, next };
}

/**
 * The ended questions of this computer and every paired one, newest first. Each computer answers for itself and is
 * read again when it says its items changed or comes back online. One that is away keeps the rows it gave last; one
 * that is older, and does not know the question, has none.
 */
export function useQuestionHistory(): { rows: HistoryRow[]; more: boolean; showMore: () => void } {
	const [count, setCount] = useState(HISTORY_STEP);
	const [read, setRead] = useState<ReadonlyMap<string | null, Rows>>(new Map());
	const hosts = usePairedHosts();
	const latest = useRef(new Map<string | null, number>());
	const wanted = useRef(count);
	wanted.current = count;
	const online = JSON.stringify(hosts.filter(host => host.state === "online").map(host => host.deviceId));

	const load = useRef((device: string | null, from?: Rows) => {
		const turn = (latest.current.get(device) ?? 0) + 1;
		latest.current.set(device, turn);
		void readRows(device, wanted.current, from).then(
			rows => {
				if (latest.current.get(device) !== turn) return;
				setRead(before => new Map(before).set(device, rows));
				if (!from)
					snapshots().writeSoon("panel", snapshotNs(device), CACHE_KEY, {
						protocol: 2,
						history: rows.rows.slice(0, HISTORY_STEP),
						next: null,
					});
			},
			// Away, or a Momo from before the history: what is shown of it stays.
			() => {},
		);
	});

	useEffect(() => {
		if (typeof window.omp?.bots?.onItemsV2Changed !== "function") return;
		const turns = latest.current;
		const devices: (string | null)[] = [null, ...(JSON.parse(online) as string[])];
		for (const device of devices) load.current(device);
		const timers = new Map<string | null, ReturnType<typeof setTimeout>>();
		const stop = window.omp.bots.onItemsV2Changed(({ device }) => {
			if (!devices.includes(device)) return;
			clearTimeout(timers.get(device));
			timers.set(
				device,
				setTimeout(() => load.current(device), SETTLE_MS),
			);
		});
		return () => {
			stop();
			for (const timer of timers.values()) clearTimeout(timer);
			// An answer still on its way belongs to no one now.
			for (const device of devices) turns.set(device, (turns.get(device) ?? 0) + 1);
		};
	}, [online]);

	// A computer owes older rows while it has given fewer than are asked for.
	useEffect(() => {
		for (const [device, rows] of read) if (rows.next && rows.rows.length < count) load.current(device, rows);
	}, [read, count]);

	const { rows, more } = useMemo(() => {
		const source = (device?: string, deviceName?: string, away = false): HistorySource => {
			const { rows, next } = read.get(device ?? null) ?? cached(device ?? null) ?? { rows: [], next: null };
			// One that is away has no older rows to give.
			return { device, deviceName, rows, next: away ? null : next };
		};
		return mergeHistory(
			[source(), ...hosts.map(host => source(host.deviceId, host.name, host.state !== "online"))],
			count,
		);
	}, [read, hosts, count]);
	return { rows, more, showMore: () => setCount(shown => shown + HISTORY_STEP) };
}
