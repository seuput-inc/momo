/**
 * Foreign-session import wizard (Claude/Codex → OMP copy) with source tabs,
 * project/time/text filters, batch progress, and background completion on close.
 */

import { Download, Inbox, RotateCw } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RpcForeignSessionInfo, RpcResponse } from "../../../shared/rpc-types";
import { useShellInput } from "../../hooks/use-shell-mode";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { cx, formatTimeAgo } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import {
	Button,
	Card,
	Checkbox,
	EmptyState,
	IconButton,
	InlineNotice,
	Modal,
	ProgressBar,
	SearchField,
	Select,
	SkeletonRows,
	Tabs,
} from "../common";
import { DEFAULT_SKELETON_WIDTHS } from "./picker-shell";

type Source = "claude" | "codex";
type Range = "all" | "7" | "30" | "90";

const SOURCES: Source[] = ["claude", "codex"];
const RANGES: readonly Range[] = ["all", "7", "30", "90"];
const DAY_MS = 86_400_000;
const sessionKey = (source: Source, id: string) => `${source}:${id}`;
const titled = (s: RpcForeignSessionInfo) => s.title !== undefined && s.title.trim() !== (s.firstMessage ?? "").trim();

interface SourceState {
	loading: boolean;
	error: InlineFailure | null;
	sessions: RpcForeignSessionInfo[];
}

export function ImportForeignDialog() {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(s => s.status) === "ready";
	const touch = useShellInput() === "touch";
	const close = useUiStore(s => s.closeImportDialog);
	const [source, setSource] = useState<Source>("claude");
	const [states, setStates] = useState<Partial<Record<Source, SourceState>>>({});
	const [query, setQuery] = useState("");
	const [project, setProject] = useState("");
	const [range, setRange] = useState<Range>("all");
	const [selected, setSelected] = useState<Set<string>>(new Set());
	const [importing, setImporting] = useState(false);
	const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
	const [importError, setImportError] = useState<InlineFailure | null>(null);
	const [completed, setCompleted] = useState<Set<string>>(new Set());
	const open = useRef(true);
	const generation = useRef(0);

	useEffect(
		() => () => {
			open.current = false;
		},
		[],
	);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a different session client invalidates pending imports.
	useEffect(() => {
		generation.current++;
		return () => void generation.current++;
	}, [tabRpc]);

	const setSourceState = useCallback(
		(target: Source, next: SourceState) => setStates(current => ({ ...current, [target]: next })),
		[],
	);

	const load = useCallback(
		async (target: Source, force = false) => {
			if (!sidecarReady) return;
			const existing = states[target];
			if (!force && existing && (existing.sessions.length > 0 || existing.error !== null || existing.loading))
				return;
			setSourceState(target, { loading: true, error: null, sessions: [] });
			const version = generation.current;
			const fallback = t("import.sourceUnavailable", { source: target });
			try {
				const res = await tabRpc.listForeignSessions(target);
				if (version !== generation.current) return;
				setSourceState(
					target,
					res.success
						? {
								loading: false,
								error: null,
								sessions: (res.data as { sessions?: RpcForeignSessionInfo[] } | undefined)?.sessions ?? [],
							}
						: { loading: false, error: inlineFailure(res, fallback), sessions: [] },
				);
			} catch (cause) {
				if (generation.current === version)
					setSourceState(target, { loading: false, error: inlineFailure(cause, fallback), sessions: [] });
			}
		},
		[sidecarReady, states, t, tabRpc.listForeignSessions, setSourceState],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: keyed reload by design.
	useEffect(() => {
		if (!sidecarReady) {
			setSourceState(source, {
				loading: false,
				error: { message: t("import.sourceUnavailable", { source }), cause: t("import.notConnected") },
				sessions: [],
			});
			return;
		}
		void load(source, true);
	}, [source, sidecarReady, tabRpc]);

	const state = states[source];
	const projects = useMemo(() => {
		const counts = new Map<string, number>();
		for (const s of state?.sessions ?? []) counts.set(s.cwd, (counts.get(s.cwd) ?? 0) + 1);
		return [...counts].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
	}, [state]);

	const filtered = useMemo(() => {
		const q = query.trim().toLowerCase();
		const since = range === "all" ? null : Date.now() - Number(range) * DAY_MS;
		return (state?.sessions ?? []).filter(
			s =>
				(!project || s.cwd === project) &&
				(since === null || Date.parse(s.modified) >= since) &&
				(!q || [s.title, s.firstMessage, s.cwd].some(v => (v ?? "").toLowerCase().includes(q))),
		);
	}, [state, query, project, range]);

	const selectable = filtered.filter(s => !completed.has(sessionKey(source, s.id)));
	const allSelected = selectable.length > 0 && selectable.every(s => selected.has(sessionKey(source, s.id)));

	const mutateSelected = (keys: string[], remove: boolean) =>
		setSelected(current => {
			const next = new Set(current);
			for (const k of keys)
				if (remove) next.delete(k);
				else next.add(k);
			return next;
		});

	const doImport = async () => {
		if (!sidecarReady) return;
		const sessions = (state?.sessions ?? []).filter(s => selected.has(sessionKey(source, s.id)));
		if (sessions.length === 0 || importing) return;
		setImporting(true);
		setImportError(null);
		setProgress({ done: 0, total: sessions.length });
		const failed = new Set<string>();
		let lastFailure: InlineFailure | null = null;
		try {
			let firstImported: { sessionPath: string; sessionId: string; cwd: string } | null = null;
			let importedCount = 0;
			for (const [i, session] of sessions.entries()) {
				let res: RpcResponse | null = null;
				let thrown: unknown;
				try {
					res = await tabRpc.importForeignSession(source, session.id);
				} catch (cause) {
					thrown = cause;
				}
				setProgress({ done: i + 1, total: sessions.length });
				const data = res?.success
					? (res.data as { sessionPath?: string; sessionId?: string; cwd?: string } | undefined)
					: undefined;
				const key = sessionKey(source, session.id);
				if (!data?.sessionPath || !data.sessionId) {
					failed.add(key);
					lastFailure = inlineFailure(thrown ?? res, t("import.failed"));
					setImportError(lastFailure);
					continue;
				}
				importedCount += 1;
				setCompleted(current => new Set([...current, key]));
				firstImported ??= {
					sessionPath: data.sessionPath,
					sessionId: data.sessionId,
					cwd: data.cwd ?? session.cwd,
				};
			}
			if (!open.current) {
				if (importedCount > 0)
					toast({ variant: "success", message: t("import.imported", { count: importedCount }) });
				if (failed.size > 0)
					toast({
						variant: "error",
						title: t("import.failedN", { count: failed.size }),
						message: lastFailure?.message ?? t("import.failed"),
					});
				return;
			}
			if (importedCount === 0) return;
			if (sessions.length === 1 && firstImported) {
				if (await useTabsStore.getState().openTab({ sessionPath: firstImported.sessionPath })) close();
				else setImportError({ message: t("import.openFailed", { path: firstImported.sessionPath }) });
				return;
			}
			toast({ variant: "success", message: t("import.imported", { count: importedCount }) });
			setSelected(failed);
			await load(source, true);
		} catch (cause) {
			setImportError(inlineFailure(cause, t("import.failed")));
		} finally {
			setImporting(false);
			setProgress(null);
		}
	};

	return (
		<Modal
			footer={
				<>
					{progress ? (
						<span className="mr-auto flex min-w-0 items-center gap-2" data-import-progress>
							<ProgressBar
								ariaLabel={t("import.progress", { done: progress.done, total: progress.total })}
								className="w-32"
								tone="progress"
								value={progress.done / progress.total}
							/>
							<span className="text-sc-sm text-(--sc-text-muted)" role="status">
								{t("import.progress", { done: progress.done, total: progress.total })}
							</span>
						</span>
					) : (
						<span className="mr-auto text-sc-sm text-(--sc-text-muted)">{t("import.copyNote")}</span>
					)}
					<Button
						disabled={!sidecarReady || selected.size === 0 || importing}
						disabledReason={!sidecarReady ? t("import.notConnected") : undefined}
						icon={<Download />}
						loading={importing}
						onClick={() => void doImport()}
						size="sm"
						variant="primary"
					>
						{selected.size > 0 ? t("import.importN", { count: selected.size }) : t("import.import")}
					</Button>
				</>
			}
			onClose={() => {
				if (importing) toast({ variant: "info", message: t("import.background") });
				close();
			}}
			open
			size="lg"
			title={t("import.title")}
		>
			<div className={cx("flex flex-wrap items-center gap-2", touch ? "mb-4" : "mb-3")}>
				<Tabs
					activeId={source}
					ariaLabel={t("import.source")}
					onChange={id => {
						setSource(id as Source);
						setSelected(new Set());
						setProject("");
					}}
					tabs={SOURCES.map(c => ({ id: c, label: c === "claude" ? "Claude" : "Codex", disabled: importing }))}
					variant="segmented"
				/>
				<div
					className={cx(
						"ml-auto flex min-w-48 flex-1 items-center sm:max-w-72",
						touch ? "gap-2.5 [--hit-gap-x:10px]" : "gap-1",
					)}
				>
					<div className="min-w-0 flex-1">
						<SearchField
							autoFocus
							label={t("import.search")}
							onValueChange={setQuery}
							placeholder={t("import.search")}
							value={query}
						/>
					</div>
					<IconButton
						disabled={!sidecarReady || importing || state?.loading}
						icon={<RotateCw />}
						label={sidecarReady ? t("common.refresh") : t("import.notConnected")}
						onClick={() => void load(source, true)}
					/>
				</div>
			</div>
			<div className={cx("mb-2 flex flex-wrap items-center gap-2", touch && "[--hit-gap-y:16px]")}>
				<label
					className="mr-auto inline-flex items-center gap-2 text-sc-sm text-(--sc-text-secondary)"
					data-check-label
				>
					<Checkbox
						checked={allSelected}
						data-import-select-all
						disabled={!sidecarReady || importing || selectable.length === 0}
						onChange={() =>
							mutateSelected(
								selectable.map(s => sessionKey(source, s.id)),
								allSelected,
							)
						}
					/>
					{t("import.selectAll", { count: selectable.length })}
				</label>
				<div className="w-56">
					<Select
						aria-label={t("import.project")}
						controlSize="sm"
						data-import-project
						disabled={importing}
						onChange={e => setProject(e.target.value)}
						options={[
							{ value: "", label: t("import.allProjects") },
							...projects.map(([cwd, count]) => ({ value: cwd, label: `${cwd} (${count})` })),
						]}
						value={project}
					/>
				</div>
				<div className="w-36">
					<Select
						aria-label={t("import.range")}
						controlSize="sm"
						data-import-range
						disabled={importing}
						onChange={e => setRange(RANGES.find(v => v === e.target.value) ?? "all")}
						options={RANGES.map(value => ({
							value,
							label: value === "all" ? t("import.range.all") : t("import.range.days", { count: value }),
						}))}
						value={range}
					/>
				</div>
			</div>
			{importError && (
				<InlineNotice className="mb-2" detail={importError.cause} live title={importError.message} tone="danger" />
			)}
			<Card
				className={cx(
					"max-h-[46vh] overflow-y-auto",
					(state?.loading || state?.error || filtered.length > 0) && "min-h-48",
				)}
				padding="none"
			>
				{state?.loading && (
					<SkeletonRows className="py-2" label={t("common.loading")} widths={DEFAULT_SKELETON_WIDTHS} />
				)}
				{state?.error && (
					<InlineNotice
						className="px-4 py-6"
						detail={state.error.cause}
						live
						title={state.error.message}
						tone="danger"
					/>
				)}
				{!state?.loading && !state?.error && filtered.length === 0 && (
					<EmptyState
						className="py-5"
						description={query ? undefined : t(`import.looked.${source}`)}
						icon={<Inbox />}
						size="sm"
						title={query ? t("import.noMatch", { query }) : t("import.empty")}
					/>
				)}
				{!state?.loading &&
					!state?.error &&
					filtered.map(session => {
						const key = sessionKey(source, session.id);
						const isTitled = titled(session);
						return (
							<label
								className="flex cursor-pointer flex-wrap items-start gap-3 border-b border-(--sc-line) px-3 py-2.5 last:border-0 hover:bg-(--sc-hover)"
								data-check-label
								key={session.id}
							>
								<Checkbox
									checked={selected.has(key)}
									className="mt-1"
									disabled={!sidecarReady || importing || completed.has(key)}
									onChange={() => mutateSelected([key], selected.has(key))}
									title={!sidecarReady ? t("import.notConnected") : undefined}
								/>
								<span className="min-w-0 flex-1">
									<span
										className={cx(
											"block text-sc-md font-medium text-(--sc-text)",
											isTitled ? "truncate" : "whitespace-pre-wrap break-words",
										)}
									>
										{(isTitled ? session.title : session.firstMessage) ?? t("import.untitled")}
										{completed.has(key) && (
											<span className="ml-2 text-(--sc-success)">{t("import.done")}</span>
										)}
									</span>
									{isTitled && session.firstMessage && (
										<span className="mt-0.5 block whitespace-pre-wrap text-sc-sm break-words text-(--sc-text-secondary)">
											{session.firstMessage}
										</span>
									)}
									<span className="mt-0.5 block truncate font-mono text-sc-xs text-(--sc-text-muted)">
										{session.cwd}
									</span>
								</span>
								<span className="ml-auto shrink-0 text-right text-sc-xs text-(--sc-text-muted)">
									{formatTimeAgo(session.modified)}
									{session.messageCount !== undefined && (
										<span className="block">{t("import.messages", { count: session.messageCount })}</span>
									)}
								</span>
							</label>
						);
					})}
			</Card>
		</Modal>
	);
}
