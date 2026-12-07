/**
 * Debugger console: structured front-end over the agent `debug` RPC tool
 * (sessions strip, action bar, structured results pane, raw-JSON editor).
 */

import {
	ArrowDownToLine,
	ArrowRightToLine,
	ArrowUpFromLine,
	Bug,
	Layers,
	ListTree,
	type LucideIcon,
	Pause,
	Play,
	Plug,
	RefreshCw,
	Rocket,
	Square,
	Terminal,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { RpcDebugAction, RpcDebugParams } from "../../../shared/rpc-types";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { cx, resultDetails, resultText } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { asNumber, asRecord, asString } from "../../lib/wire-value";
import { useSessionStore } from "../../stores/session";
import { useUiStore } from "../../stores/ui";
import {
	Badge,
	type BadgeVariant,
	Button,
	Card,
	DisclosureButton,
	EmptyState,
	InlineNotice,
	ListRow,
	Modal,
	SectionLabel,
	Spinner,
	TextArea,
} from "../common";
import { PickerBodyState } from "./picker-shell";

type TranslateFn = (key: string, params?: Record<string, string | number>) => string;
type SourceLoc = { sourcePath?: string; line?: number; column?: number };
interface DebugSessionSummary extends SourceLoc {
	id: string;
	adapter: string;
	status: string;
	cwd?: string;
	program?: string;
	stopReason?: string;
	frameName?: string;
	exitCode?: number;
	threadId?: number;
	needsConfigurationDone: boolean;
	lastUsedAt?: string;
}
interface DebugStackFrame extends SourceLoc {
	id: number;
	name: string;
}

const parseLoc = (r: Record<string, unknown>): SourceLoc => {
	const source = asRecord(r.source);
	return {
		sourcePath: asString(source?.path) ?? asString(source?.name),
		line: asNumber(r.line),
		column: asNumber(r.column),
	};
};

function asSummary(value: unknown): DebugSessionSummary | undefined {
	const r = asRecord(value);
	const [id, adapter, status] = [asString(r?.id), asString(r?.adapter), asString(r?.status)];
	if (!r || !id || !adapter || !status) return undefined;
	return {
		id,
		adapter,
		status,
		...parseLoc(r),
		cwd: asString(r.cwd),
		program: asString(r.program),
		stopReason: asString(r.stopReason),
		frameName: asString(r.frameName),
		exitCode: asNumber(r.exitCode),
		threadId: asNumber(r.threadId),
		needsConfigurationDone: r.needsConfigurationDone === true,
		lastUsedAt: asString(r.lastUsedAt),
	};
}

const asItems = <T,>(value: unknown, parse: (item: unknown) => T | undefined): T[] | undefined =>
	Array.isArray(value)
		? value.flatMap(item => {
				const p = parse(item);
				return p ? [p] : [];
			})
		: undefined;

const asThreads = (value: unknown) =>
	asItems(value, item => {
		const r = asRecord(item);
		const [id, name] = [asNumber(r?.id), asString(r?.name)];
		return id !== undefined && name ? { id, name } : undefined;
	});

const asFrames = (value: unknown) =>
	asItems<DebugStackFrame>(value, item => {
		const r = asRecord(item);
		const [id, name] = [asNumber(r?.id), asString(r?.name)];
		return r && id !== undefined && name ? { id, name, ...parseLoc(r) } : undefined;
	});

const formatLoc = ({ sourcePath, line, column }: SourceLoc) =>
	!sourcePath
		? undefined
		: line === undefined
			? sourcePath
			: `${sourcePath}:${line}${column !== undefined ? `:${column}` : ""}`;

function pickActiveSession(sessions: DebugSessionSummary[], preferredId: string | null): string | null {
	if (preferredId && sessions.some(s => s.id === preferredId)) return preferredId;
	const live = sessions.filter(s => s.status !== "terminated");
	const pool = live.length > 0 ? live : sessions;
	return (
		pool.reduce<DebugSessionSummary | undefined>(
			(best, s) => (!best || (s.lastUsedAt ?? "") > (best.lastUsedAt ?? "") ? s : best),
			undefined,
		)?.id ?? null
	);
}

const READONLY_ACTIONS = new Set([
	"output",
	"threads",
	"stack_trace",
	"scopes",
	"variables",
	"disassemble",
	"read_memory",
	"loaded_sources",
	"modules",
	"sessions",
]);
const SNAPSHOT_ACTIONS = new Set([
	"continue",
	"step_over",
	"step_in",
	"step_out",
	"pause",
	"terminate",
	"launch",
	"attach",
]);
const STATUS_VARIANTS: Record<string, BadgeVariant> = {
	launching: "info",
	configuring: "info",
	stopped: "warning",
	running: "success",
	terminated: "muted",
};
const PRESETS: ReadonlyArray<[RpcDebugAction, string]> = [
	["sessions", "debug.sessions"],
	["threads", "debug.threads"],
	["stack_trace", "debug.stack"],
	["continue", "debug.continue"],
	["pause", "debug.pause"],
	["output", "debug.output"],
];
const LAUNCH_EXAMPLE: RpcDebugParams = { action: "launch", program: "./path/to/program", adapter: "lldb-dap" };
const ATTACH_EXAMPLE: RpcDebugParams = { action: "attach", pid: 1234 };
const isLive = (a?: DebugSessionSummary) => a !== undefined && a.status !== "terminated";
const isStopped = (a?: DebugSessionSummary) => a?.status === "stopped";
const ACTION_DEFS: ReadonlyArray<[RpcDebugAction, string, LucideIcon, (a?: DebugSessionSummary) => boolean, boolean?]> =
	[
		["threads", "debug.threads", ListTree, isLive],
		["stack_trace", "debug.stack", Layers, isStopped],
		["continue", "debug.continue", Play, a => isStopped(a) || a?.status === "configuring"],
		["pause", "debug.pause", Pause, a => a?.status === "running"],
		["step_over", "debug.stepOver", ArrowRightToLine, isStopped],
		["step_in", "debug.stepIn", ArrowDownToLine, isStopped],
		["step_out", "debug.stepOut", ArrowUpFromLine, isStopped],
		["output", "debug.output", Terminal, a => a !== undefined],
		["terminate", "debug.terminate", Square, isLive, true],
	];
const SCROLLBACK_CLASS =
	"max-h-64 overflow-auto whitespace-pre-wrap break-all rounded-(--sc-radius-md) font-mono text-sc-sm leading-relaxed text-(--sc-text)";

function StatusBadge({ status, t }: { status: string; t: TranslateFn }) {
	const variant = STATUS_VARIANTS[status];
	return (
		<Badge dot pulse={status === "running"} variant={variant ?? "default"}>
			{variant ? t(`debug.status.${status}`) : status}
		</Badge>
	);
}

function outcomeFor(
	action: RpcDebugAction,
	details: Record<string, unknown> | undefined,
	snapshot: DebugSessionSummary,
	t: TranslateFn,
): string | null {
	if (action === "pause") return t("debug.outcome.paused");
	if (action === "terminate") return t("debug.outcome.sessionTerminated");
	if (!["continue", "step_over", "step_in", "step_out"].includes(action)) return null;
	if (details?.timedOut === true) return t("debug.outcome.timeout");
	const state = asString(details?.state);
	if (state === "stopped") {
		const location = formatLoc(snapshot);
		return location ? t("debug.outcome.stopped", { location }) : t("debug.outcome.stoppedGeneric");
	}
	return state === "terminated" || state === "running" ? t(`debug.outcome.${state}`) : null;
}

function ResultBody({ result, t }: { result: { action: RpcDebugAction; data: unknown }; t: TranslateFn }) {
	const details = resultDetails(result.data);
	const snapshot = asSummary(details?.snapshot);

	if (result.action === "threads") {
		const threads = asThreads(details?.threads);
		if (threads) {
			if (threads.length === 0) return <EmptyState size="sm" title={t("debug.emptyThreads")} />;
			return (
				<Card className="overflow-hidden" padding="none">
					<div className="grid grid-cols-[3rem_minmax(0,1fr)_auto] gap-2 border-b border-(--sc-line) px-3 py-1.5 text-sc-xs font-medium text-(--sc-text-muted)">
						<span>{t("debug.col.id")}</span>
						<span>{t("debug.col.name")}</span>
						<span>{t("debug.col.state")}</span>
					</div>
					{threads.map(thread => (
						<div
							className="grid grid-cols-[3rem_minmax(0,1fr)_auto] items-center gap-2 border-t border-(--sc-line) px-3 py-1.5"
							key={thread.id}
						>
							<span className="font-mono text-sc-md text-(--sc-text)">{thread.id}</span>
							<span className="truncate text-sc-md text-(--sc-text)">{thread.name}</span>
							{snapshot?.threadId === thread.id ? (
								<StatusBadge status={snapshot.status} t={t} />
							) : (
								<span className="text-sc-sm text-(--sc-text-muted)">—</span>
							)}
						</div>
					))}
				</Card>
			);
		}
	}

	if (result.action === "stack_trace") {
		const frames = asFrames(details?.stackFrames);
		if (frames) {
			if (frames.length === 0) return <EmptyState size="sm" title={t("debug.emptyFrames")} />;
			return (
				<div className="flex flex-col gap-0.5">
					{frames.map((frame, i) => {
						const location = formatLoc(frame);
						return (
							<div
								className="flex flex-wrap items-baseline gap-2 rounded-(--sc-radius-md) px-2 py-1 hover:bg-(--sc-hover)"
								key={frame.id}
							>
								<span className="w-7 shrink-0 text-right font-mono text-sc-sm text-(--sc-text-muted)">
									#{i}
								</span>
								<span className="min-w-0 break-all font-mono text-sc-md text-(--sc-text)">{frame.name}</span>
								{location && (
									<span className="ml-auto font-mono text-sc-sm break-all text-(--sc-text-muted)">
										{location}
									</span>
								)}
							</div>
						);
					})}
				</div>
			);
		}
	}

	if (result.action === "output") {
		const output = asString(details?.output) ?? resultText(result.data);
		return output ? (
			<pre className={SCROLLBACK_CLASS}>{output}</pre>
		) : (
			<EmptyState size="sm" title={t("debug.noOutput")} />
		);
	}

	if (snapshot && SNAPSHOT_ACTIONS.has(result.action)) {
		const frame = [snapshot.frameName, formatLoc(snapshot)].filter(Boolean).join(" @ ");
		const outcome = outcomeFor(result.action, details, snapshot, t);
		const metaRows: Array<[string, string | undefined, boolean?]> = [
			[t("debug.meta.program"), snapshot.program, true],
			[t("debug.meta.stopReason"), snapshot.stopReason],
			[t("debug.meta.location"), frame || undefined, true],
			[t("debug.meta.exitCode"), snapshot.exitCode !== undefined ? String(snapshot.exitCode) : undefined],
		];
		return (
			<Card className="flex flex-col gap-1.5" padding="sm">
				<div className="flex flex-wrap items-center gap-2">
					<span className="font-mono text-sc-md font-medium text-(--sc-text)">{snapshot.adapter}</span>
					<StatusBadge status={snapshot.status} t={t} />
					<span className="ml-auto font-mono text-sc-xs text-(--sc-text-muted)">{snapshot.id}</span>
				</div>
				{outcome && <div className="text-sc-md text-(--sc-text)">{outcome}</div>}
				<div className="flex flex-col gap-0.5 text-sc-sm text-(--sc-text-muted)">
					{metaRows.map(([label, value, mono]) =>
						value ? (
							<div className="flex gap-2" key={label}>
								<span className="w-20 shrink-0">{label}</span>
								<span className={cx("min-w-0 break-all text-(--sc-text)", mono && "font-mono")}>{value}</span>
							</div>
						) : null,
					)}
				</div>
			</Card>
		);
	}

	const text = resultText(result.data);
	return text ? <pre className={SCROLLBACK_CLASS}>{text}</pre> : <EmptyState size="sm" title={t("debug.noResult")} />;
}

export function DebugConsoleDialog() {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(s => s.status) === "ready";
	const open = useUiStore(s => s.debugOpen);
	const close = useUiStore(s => s.closeDebug);
	const [sessions, setSessions] = useState<DebugSessionSummary[] | null>(null);
	const [sessionsError, setSessionsError] = useState<InlineFailure | null>(null);
	const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
	const [selectedSessionId, setSelectedSessionId] = useState<string | null>(null);
	const [result, setResult] = useState<{ action: RpcDebugAction; data: unknown } | null>(null);
	const [error, setError] = useState<InlineFailure | null>(null);
	const [pending, setPending] = useState(0);
	const [request, setRequest] = useState('{\n  "action": "sessions"\n}');
	const [advancedOpen, setAdvancedOpen] = useState(false);

	const execDebug = useCallback(
		async (params: RpcDebugParams): Promise<{ ok: true; data: unknown } | { ok: false; failure: InlineFailure }> => {
			if (!sidecarReady) return { ok: false, failure: { message: t("common.notConnected") } };
			setPending(v => v + 1);
			try {
				const res = await tabRpc.debug(params);
				return res.success
					? { ok: true, data: res.data }
					: { ok: false, failure: inlineFailure(res, t("debug.requestFailed")) };
			} catch (cause) {
				return { ok: false, failure: inlineFailure(cause, t("debug.requestFailed")) };
			} finally {
				setPending(v => Math.max(0, v - 1));
			}
		},
		[sidecarReady, t, tabRpc.debug],
	);

	const refreshSessions = useCallback(async () => {
		setSessionsError(null);
		const outcome = await execDebug({ action: "sessions" });
		if (!outcome.ok) return setSessionsError(outcome.failure);
		const list = asItems(resultDetails(outcome.data)?.sessions, asSummary) ?? [];
		setSessions(list);
		setActiveSessionId(prev => pickActiveSession(list, prev));
		setSelectedSessionId(prev => (prev && list.some(s => s.id === prev) ? prev : pickActiveSession(list, null)));
	}, [execDebug]);

	useEffect(() => {
		if (open) void refreshSessions();
	}, [open, refreshSessions]);

	const runAction = async (params: RpcDebugParams) => {
		setError(null);
		setRequest(JSON.stringify(params, null, 2));
		const outcome = await execDebug(params);
		if (outcome.ok) {
			setResult({ action: params.action, data: outcome.data });
			const snapshot = asSummary(resultDetails(outcome.data)?.snapshot);
			if (snapshot) {
				setActiveSessionId(snapshot.id);
				setSelectedSessionId(snapshot.id);
			}
		} else {
			setError(outcome.failure);
		}
		if (!READONLY_ACTIONS.has(params.action)) await refreshSessions();
	};

	const runRaw = async () => {
		setError(null);
		let value: unknown;
		try {
			value = JSON.parse(request);
		} catch (cause) {
			return setError({ message: t("debug.invalidJson"), cause });
		}
		if (typeof asRecord(value)?.action !== "string") return setError({ message: t("debug.actionRequired") });
		await runAction(value as RpcDebugParams);
	};

	const fillExample = (example: RpcDebugParams) => {
		setRequest(JSON.stringify(example, null, 2));
		setAdvancedOpen(true);
	};

	const activeSession = sessions?.find(s => s.id === activeSessionId);
	const notConnected = !sidecarReady ? t("common.notConnected") : undefined;

	return (
		<Modal
			footer={
				advancedOpen ? (
					<Button
						disabled={!sidecarReady || pending > 0}
						disabledReason={notConnected}
						icon={<Bug />}
						onClick={() => void runRaw()}
						variant="primary"
					>
						{t("debug.run")}
					</Button>
				) : undefined
			}
			onClose={close}
			open={open}
			size="lg"
			title={t("debug.title")}
		>
			<div className="flex flex-col gap-4">
				<section>
					<SectionLabel
						action={
							<Button
								disabled={!sidecarReady || pending > 0}
								disabledReason={notConnected}
								icon={<RefreshCw />}
								onClick={() => void refreshSessions()}
								size="sm"
								variant="ghost"
							>
								{t("common.refresh")}
							</Button>
						}
						className="mb-1"
					>
						{t("debug.sessions")}
					</SectionLabel>
					{sessions === null ? (
						<PickerBodyState
							error={sessionsError}
							errorClassName="px-1"
							loading={!sessionsError}
							loadingLabel={t("common.loading")}
							onRetry={() => void refreshSessions()}
							retryDisabled={!sidecarReady}
							retryDisabledReason={notConnected}
							retryIcon={<RefreshCw />}
							retryLabel={t("common.refresh")}
						>
							{null}
						</PickerBodyState>
					) : sessions.length === 0 ? (
						<EmptyState
							actions={
								<div className="flex flex-wrap justify-center gap-2" data-debug-examples>
									<Button
										icon={<Rocket />}
										onClick={() => fillExample(LAUNCH_EXAMPLE)}
										size="sm"
										variant="secondary"
									>
										{t("debug.fillLaunch")}
									</Button>
									<Button
										icon={<Plug />}
										onClick={() => fillExample(ATTACH_EXAMPLE)}
										size="sm"
										variant="secondary"
									>
										{t("debug.fillAttach")}
									</Button>
								</div>
							}
							description={t("debug.noSessionsHint")}
							icon={<Bug />}
							size="sm"
							title={t("debug.noSessions")}
						/>
					) : (
						<div className="flex max-h-40 flex-col gap-1.5 overflow-auto">
							{sessionsError && (
								<InlineNotice detail={sessionsError.cause} live title={sessionsError.message} tone="danger" />
							)}
							{sessions.map(session => {
								const details = [
									session.program,
									session.stopReason ? `${t("debug.meta.stopReason")}: ${session.stopReason}` : undefined,
									formatLoc(session),
								].filter(Boolean);
								return (
									<ListRow
										description={details.length > 0 ? details.join(" · ") : undefined}
										key={session.id}
										meta={<span className="font-mono">{session.id}</span>}
										onClick={() => setSelectedSessionId(session.id)}
										selected={session.id === selectedSessionId}
										title={
											<span className="inline-flex items-center gap-2">
												<span className="font-mono font-medium">{session.adapter}</span>
												<StatusBadge status={session.status} t={t} />
												{session.id === activeSessionId && (
													<Badge variant="info">{t("debug.active")}</Badge>
												)}
											</span>
										}
									/>
								);
							})}
						</div>
					)}
				</section>

				{activeSession && (
					<div className="flex flex-wrap gap-2">
						{ACTION_DEFS.map(([action, labelKey, Icon, enabled, danger]) => (
							<Button
								disabled={!sidecarReady || pending > 0 || !enabled(activeSession)}
								disabledReason={notConnected}
								icon={<Icon />}
								key={action}
								onClick={() => void runAction({ action })}
								size="sm"
								variant={danger ? "danger" : "secondary"}
							>
								{t(labelKey)}
							</Button>
						))}
					</div>
				)}

				{error && <InlineNotice detail={error.cause} live title={error.message} tone="danger" />}

				{(activeSession || result) && (
					<section>
						<SectionLabel
							action={<span>{pending > 0 ? <Spinner label={t("debug.running")} size="sm" /> : null}</span>}
							className="mb-1"
						>
							{t("debug.result")}
						</SectionLabel>
						<Card className="max-h-72 min-h-28 overflow-auto">
							{result ? (
								<ResultBody result={result} t={t} />
							) : (
								<EmptyState size="sm" title={t("debug.noResult")} />
							)}
						</Card>
					</section>
				)}

				<Card padding="none">
					<DisclosureButton
						chevronClassName="size-(--sc-icon-sm)"
						className="min-h-9 rounded-(--sc-radius-md) px-3 py-2 text-sc-md font-medium text-(--sc-text-secondary) hover:bg-(--sc-hover) hover:text-(--sc-text)"
						onToggle={() => setAdvancedOpen(v => !v)}
						open={advancedOpen}
					>
						{t("debug.advanced")}
					</DisclosureButton>
					{advancedOpen && (
						<div className="flex flex-col gap-3 border-t border-(--sc-line) px-3 py-3">
							<div className="flex flex-wrap gap-2">
								{PRESETS.map(([action, labelKey]) => (
									<Button
										disabled={!sidecarReady}
										disabledReason={notConnected}
										key={labelKey}
										onClick={() => void runAction({ action })}
										size="sm"
										variant="secondary"
									>
										{t(labelKey)}
									</Button>
								))}
							</div>
							<TextArea
								label={t("debug.request")}
								mono
								onChange={e => setRequest(e.target.value)}
								rows={7}
								spellCheck={false}
								value={request}
							/>
						</div>
					)}
				</Card>
			</div>
		</Modal>
	);
}
