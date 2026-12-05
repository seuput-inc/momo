/**
 * Requests: paginated table of recent requests with a detail drawer that
 * fetches /api/request/:id on row click.
 */

import { ChevronLeft, ChevronRight } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { RequestDetail, RequestPage, RequestRow } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { compact, formatMs } from "../../lib/chart";
import { inlineFailure } from "../../lib/error-detail";
import { formatUsd, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useFocusedTabDevice } from "../../stores/remote";
import { Badge, Button, Card, ErrorDetail, SectionLabel, Sheet, Spinner } from "../common";
import { ModelLabel } from "../settings/ModelLabel";
import { compactModelLabel, compactModelLabels, compactModelText } from "../settings/providers/provider-marks";
import { projectLabel } from "./ProjectsRoute";
import { RouteFrame, type StatColumn, type StatsRange, StatTable, stopReasonLabel } from "./shared";

const PAGE_SIZE = 25;
/** Request detail sheet; keeps the last row mounted while the sheet animates closed. */
function RequestDetailSheet({ row, onClose }: { row: RequestRow | null; onClose: () => void }) {
	const [shown, setShown] = useState(row);
	if (row && row !== shown) setShown(row);
	return (
		<Sheet
			onClose={onClose}
			open={row !== null}
			size="lg"
			title={shown ? compactModelText(compactModelLabel({ provider: shown.provider, id: shown.model })) : ""}
		>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">
				{shown ? new Date(shown.timestamp).toLocaleString(uiLocale()) : undefined}
			</div>
			{shown && <RequestDetailBody row={shown} />}
		</Sheet>
	);
}

function RequestDetailBody({ row }: { row: RequestRow }) {
	const t = useT();
	const device = useFocusedTabDevice();
	const [detail, setDetail] = useState<RequestDetail | null>(null);
	const [loading, setLoading] = useState(true);
	const [error, setError] = useState<string | null>(null);

	useEffect(() => {
		if (row.id === undefined) {
			setDetail(null);
			setLoading(false);
			return;
		}
		let cancelled = false;
		setLoading(true);
		setError(null);
		window.omp.stats
			.fetch(`/api/request/${row.id}`, undefined, device)
			.then(result => {
				if (result && typeof result === "object" && "error" in result) throw new Error(String(result.error));
				if (!cancelled) setDetail(result as RequestDetail);
			})
			.catch((err: unknown) => {
				if (!cancelled) setError(err instanceof Error ? err.message : String(err));
			})
			.finally(() => {
				if (!cancelled) setLoading(false);
			});
		return () => {
			cancelled = true;
		};
	}, [device, row.id]);

	return (
		<>
			<dl className="mb-4 grid grid-cols-2 gap-2">
				{[
					[t("stats.col.provider"), row.provider],
					[t("stats.requests.detail.api"), row.api],
					[t("stats.requests.detail.stopReason"), stopReasonLabel(t, row)],
					[t("stats.col.duration"), formatMs(row.duration)],
					[t("stats.col.ttft"), formatMs(row.ttft)],
					[t("stats.col.cost"), formatUsd(row.usage?.cost?.total ?? 0)],
					[t("stats.requests.detail.input"), compact(row.usage?.input ?? 0)],
					[t("stats.requests.detail.output"), compact(row.usage?.output ?? 0)],
					[t("stats.requests.detail.cacheRead"), compact(row.usage?.cacheRead ?? 0)],
					[t("stats.requests.detail.cacheWrite"), compact(row.usage?.cacheWrite ?? 0)],
				].map(([label, value]) => (
					<Card padding="sm" key={label}>
						<dt className="text-sc-xs text-(--sc-text-muted)">{label}</dt>
						<dd className="mt-0.5 truncate text-sc-sm tabular-nums text-(--sc-text)">{value}</dd>
					</Card>
				))}
			</dl>
			{row.errorMessage && (
				<div className="mb-4 rounded-(--sc-radius-md) bg-(--sc-danger-soft) px-3 py-2 font-mono text-sc-xs break-words text-(--sc-danger-on-soft)">
					{row.errorMessage}
				</div>
			)}
			<SectionLabel className="mt-8 mb-3 first:mt-0" size="title">
				{t("stats.requests.payload")}
			</SectionLabel>
			{loading ? (
				<div className="flex items-center gap-2 py-4">
					<Spinner size="sm" />
					<span className="text-sc-xs text-(--sc-text-subtle)">{t("stats.requests.loadingDetail")}</span>
				</div>
			) : error ? (
				<div className="text-sc-md text-(--sc-danger)" role="alert">
					{inlineFailure(error, t("stats.requests.detailFailed")).message}
					<ErrorDetail className="mt-0.5" error={error} />
				</div>
			) : (
				<Card
					as="pre"
					surface="1"
					className="max-h-[45vh] overflow-auto font-mono text-sc-xs break-words whitespace-pre-wrap text-(--sc-text-muted)"
				>
					{JSON.stringify({ messages: detail?.messages, output: detail?.output }, null, 2)?.slice(0, 40_000) ??
						t("stats.requests.emptyPayload")}
				</Card>
			)}
		</>
	);
}

export function RequestsRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const [cursors, setCursors] = useState<(string | null)[]>([null]);
	const page = cursors.length - 1;
	const cursor = cursors[page];
	const params = useMemo(() => ({ range, limit: String(PAGE_SIZE), ...(cursor ? { cursor } : {}) }), [range, cursor]);
	const { data, isLoading, error, serverDown, refetch } = useStats<RequestPage>("/api/stats/requests", params);
	const [selected, setSelected] = useState<RequestRow | null>(null);

	const rows = data?.rows ?? [];
	const labels = useMemo(
		() => compactModelLabels(rows.map(row => ({ provider: row.provider, id: row.model }))),
		[rows],
	);
	const pages = Math.max(1, Math.ceil((data?.total ?? 0) / PAGE_SIZE));

	const columns: StatColumn<RequestRow>[] = useMemo(
		() => [
			{
				key: "time",
				label: t("stats.col.when"),
				render: row => (
					<span className="whitespace-nowrap text-(--sc-text-muted)">
						{new Date(row.timestamp).toLocaleString(uiLocale(), {
							month: "short",
							day: "numeric",
							hour: "2-digit",
							minute: "2-digit",
							second: "2-digit",
						})}
					</span>
				),
			},
			{
				key: "model",
				label: t("stats.col.model"),
				render: row => (
					<span title={`${row.provider}/${row.model}`}>
						<ModelLabel
							className="whitespace-nowrap text-(--sc-text)"
							provider={row.provider}
							label={labels.get(`${row.provider}/${row.model}`) ?? { name: row.model }}
						/>
						<span className="block text-sc-2xs text-(--sc-text-subtle)">{row.provider}</span>
					</span>
				),
			},
			{
				key: "status",
				label: t("stats.col.status"),
				render: row => <Badge variant={row.errorMessage ? "error" : "success"}>{stopReasonLabel(t, row)}</Badge>,
			},
			{ key: "duration", label: t("stats.col.duration"), align: "right", render: row => formatMs(row.duration) },
			{ key: "ttft", label: t("stats.col.ttft"), align: "right", render: row => formatMs(row.ttft) },
			{
				key: "tokens",
				label: t("stats.col.tokens"),
				align: "right",
				render: row => compact(row.usage?.totalTokens ?? 0),
			},
			{
				key: "cost",
				label: t("stats.col.cost"),
				align: "right",
				render: row => formatUsd(row.usage?.cost?.total ?? 0),
			},
			{
				key: "folder",
				label: t("stats.col.project"),
				render: row => (
					<span className="text-sc-2xs break-all text-(--sc-text-subtle)" title={row.folder}>
						{projectLabel(row.folder)}
					</span>
				),
			},
		],
		[t, labels],
	);

	return (
		<RouteFrame
			hasData={data !== null}
			empty={rows.length === 0}
			error={error}
			serverDown={serverDown}
			loading={isLoading}
			onRetry={refetch}
		>
			<SectionLabel className="mt-8 mb-3 first:mt-0" size="title">
				{t("stats.requests.sectionTitle", { count: (data?.total ?? 0).toLocaleString(uiLocale()) })}
			</SectionLabel>
			<StatTable
				columns={columns}
				keyFor={row => `${row.id ?? row.entryId}-${row.timestamp}`}
				onRowClick={setSelected}
				rows={rows}
			/>
			<div className="mt-2 flex items-center justify-end">
				<div className="flex items-center gap-1.5">
					<Button
						disabled={page === 0 || isLoading}
						icon={<ChevronLeft className="size-(--sc-icon-sm)" />}
						onClick={() => {
							setSelected(null);
							setCursors(previous => previous.slice(0, -1));
						}}
						size="sm"
						variant="ghost"
					>
						{t("stats.requests.prev")}
					</Button>
					<span className="text-sc-2xs tabular-nums text-(--sc-text-muted)">
						{t("stats.requests.page", { page: page + 1, pages })}
					</span>
					<Button
						disabled={!data?.nextCursor || isLoading}
						onClick={() => {
							if (data?.nextCursor) {
								setSelected(null);
								setCursors(previous => [...previous, data.nextCursor]);
							}
						}}
						size="sm"
						trailingIcon={<ChevronRight className="size-(--sc-icon-sm)" />}
						variant="ghost"
					>
						{t("stats.requests.next")}
					</Button>
				</div>
			</div>
			<RequestDetailSheet onClose={() => setSelected(null)} row={selected} />
		</RouteFrame>
	);
}
