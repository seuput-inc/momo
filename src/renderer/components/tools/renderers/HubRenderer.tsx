import { Radio, Send, SquareTerminal, Users } from "lucide-react";
import { formatDuration, resultDetails, resultText } from "../../../lib/format";
import { translate, useT } from "../../../lib/i18n";
import type { ToolRendererProps } from "../ToolCard";
import { asCoordMessage, type CoordMessage, parseCoordCancelled, parseCoordReceipts } from "./CoordinationRenderer";
import { ToolSurface, ToolTextPreview } from "./ToolTextPreview";
import {
	asArray,
	asNonEmptyString,
	asNumber,
	asRecord,
	asString,
	asStringArray,
	effectiveResult,
	firstNonEmpty,
	mapDefined,
	ToolColorDot,
	ToolHeader,
	translateOrFallback,
} from "./tool-frame";

/**
 * Hub wire shape: `{ content: [{ type: "text", text }], details }` where
 * `details` is `HubDetails` (packages/coding-agent/src/tools/hub/types.ts) —
 * either `CoordinationDetails` (messaging/jobs) or `LaunchToolDetails` (supervised processes).
 */

interface RosterPeer {
	id: string;
	agent?: string;
	state?: string;
	unread?: number;
	activity?: string;
}

interface HubJobRow {
	id: string;
	status?: string;
	label?: string;
	durationMs?: number;
}

interface ProcRow {
	name: string;
	state?: string;
	pid?: number;
	exitCode?: number;
	restartCount?: number;
}

function extractPeers(details: Record<string, unknown> | undefined): RosterPeer[] {
	const out: RosterPeer[] = [];
	for (const p of asArray(details?.peers)) {
		if (typeof p === "string") {
			out.push({ id: p });
		} else {
			const pr = asRecord(p);
			if (!pr) continue;
			const unread = asNumber(pr.unread);
			out.push({
				id: firstNonEmpty(pr, "id", "displayName", "name") ?? "?",
				agent: firstNonEmpty(pr, "kind", "agent"),
				state: firstNonEmpty(pr, "status", "state"),
				unread: unread != null && unread > 0 ? unread : undefined,
				activity: asString(pr.activity),
			});
		}
		if (out.length >= 50) break;
	}
	return out;
}

function extractJobs(details: Record<string, unknown> | undefined): HubJobRow[] {
	const out: HubJobRow[] = [];
	for (const j of asArray(details?.jobs)) {
		const jr = asRecord(j);
		const id = asString(jr?.id);
		if (!jr || id === undefined) continue;
		out.push({ id, status: asString(jr.status), label: asString(jr.label), durationMs: asNumber(jr.durationMs) });
		if (out.length >= 50) return out;
	}
	for (const a of asArray(details?.agents)) {
		const ar = asRecord(a);
		const id = asString(ar?.id);
		if (!ar || id === undefined) continue;
		out.push({
			id,
			status: ar.live === false ? "stale" : "running",
			label: asString(ar.activity),
			durationMs: asNumber(ar.ageMs),
		});
		if (out.length >= 50) break;
	}
	return out;
}

function extractProcs(details: Record<string, unknown> | undefined): ProcRow[] {
	const toProc = (value: unknown): ProcRow | undefined => {
		const dr = asRecord(value);
		const name = asString(dr?.name);
		if (!dr || name === undefined) return undefined;
		const restartCount = asNumber(dr.restartCount);
		return {
			name,
			state: asString(dr.state),
			pid: asNumber(dr.pid),
			exitCode: asNumber(dr.exitCode),
			restartCount: restartCount != null && restartCount > 0 ? restartCount : undefined,
		};
	};
	const single = toProc(details?.daemon);
	const list = mapDefined(details?.daemons, toProc);
	return single ? [single, ...list] : list;
}

/** Launch details carry process state keys coordination results never define. */
function isLaunchDetails(details: Record<string, unknown>): boolean {
	return (
		"daemon" in details ||
		"daemons" in details ||
		"terminalRows" in details ||
		"spec" in details ||
		"state" in details ||
		"cursor" in details
	);
}

function messageAge(ts: number | undefined): string {
	if (!ts) return "";
	const delta = Date.now() - ts;
	return Math.max(0, delta / 1000) < 45 ? translate("time.justNow") : formatDuration(delta);
}

const STATE_COLOR: Record<string, string> = {
	running: "var(--sc-success)",
	ready: "var(--sc-success)",
	completed: "var(--sc-text-subtle)",
	exited: "var(--sc-text-subtle)",
	idle: "var(--sc-text-subtle)",
	parked: "var(--sc-warning)",
	starting: "var(--sc-accent)",
	stopping: "var(--sc-warning)",
	cancelled: "var(--sc-warning)",
	failed: "var(--sc-danger)",
	stale: "var(--sc-warning)",
};

const dotColor = (state: string | undefined) => STATE_COLOR[state ?? ""] ?? "var(--sc-text-subtle)";

function MessageLine({ message, fallbackSender }: { message: CoordMessage; fallbackSender?: string }) {
	const age = messageAge(message.ts);
	const sender = message.from ?? fallbackSender;
	return (
		<>
			<div className="flex items-center gap-2 font-mono text-omp-xs text-(--sc-text-subtle)">
				{sender && <span className="font-semibold text-(--sc-text)">{sender}</span>}
				{age && <span>{age}</span>}
			</div>
			{message.body && (
				<div className="mt-0.5 font-sans text-omp-sm leading-[1.45] text-(--sc-text-muted)">{message.body}</div>
			)}
		</>
	);
}

/** Hub: peer roster, job list, process list, or message log depending on the op. */
export function HubRenderer(props: ToolRendererProps) {
	const { args, isError } = props;
	const t = useT();
	const stateLabel = (state: string) => translateOrFallback(t, "tools.hub.state", state);
	const op = asString(args.op) ?? "";
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const launch = details != null && isLaunchDetails(details);
	const peers = launch ? [] : extractPeers(details);
	const jobs = launch ? [] : extractJobs(details);
	const receipts = launch ? [] : parseCoordReceipts(details?.receipts);
	const procs = extractProcs(details);
	const terminalRows = launch ? asStringArray(details?.terminalRows) : [];
	const spec = launch ? (asRecord(details?.spec) ?? null) : null;
	const hubState = launch ? asString(details?.state) : undefined;
	const timedOut = launch && details?.timedOut === true;
	const matched = launch ? asString(details?.matched) : undefined;
	const waited = launch ? undefined : asCoordMessage(details?.waited);
	const inbox = launch ? [] : mapDefined(details?.inbox, asCoordMessage);
	const cancelled = launch ? [] : parseCoordCancelled(details?.cancelled);
	const text = resultText(effective);
	const hasStructured =
		peers.length > 0 ||
		jobs.length > 0 ||
		receipts.length > 0 ||
		procs.length > 0 ||
		terminalRows.length > 0 ||
		spec != null ||
		hubState != null ||
		timedOut ||
		cancelled.length > 0 ||
		waited != null ||
		inbox.length > 0;

	const Icon =
		op === "send"
			? Send
			: op === "start" || op === "stop" || op === "restart"
				? SquareTerminal
				: op === "list"
					? Users
					: Radio;
	const to = asString(args.to);
	const name = asString(args.name);
	const message = asNonEmptyString(args.message);

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Icon className="size-(--sc-icon-sm) shrink-0 text-(--sc-status-subagents)" />
				<span className="font-semibold text-(--sc-text)">{op || "hub"}</span>
				{to && <span className="text-(--sc-md-link)">→ {to}</span>}
				{name && <span className="text-(--sc-status-path)">{name}</span>}
				{hubState && (
					<span className="ml-auto shrink-0 text-omp-xs" style={{ color: dotColor(hubState) }}>
						{stateLabel(hubState)}
					</span>
				)}
				{timedOut && (
					<span className="ml-auto shrink-0 text-omp-xs text-(--sc-warning)">{t("tools.hub.timedOut")}</span>
				)}
			</ToolHeader>
			{spec && (
				<ToolSurface className="py-1.5 leading-[1.6] text-(--sc-tool-output)">
					<div className="truncate">
						<span className="text-(--sc-text-subtle)">$ </span>
						{String(spec.application ?? "")} {asArray(spec.args).map(String).join(" ")}
					</div>
					{asString(spec.cwd) && <div className="truncate text-(--sc-text-subtle)">cwd: {asString(spec.cwd)}</div>}
					<div className="text-(--sc-text-subtle)">
						pty: {spec.pty === true ? "on" : "off"} · restart: {String(spec.restart ?? "no")} · persist:{" "}
						{spec.persist === true ? "on" : "off"}
						{spec.detached === true ? " · detached" : ""}
					</div>
				</ToolSurface>
			)}
			{message && (
				<ToolSurface className="rounded-(--sc-radius-md) py-1.5 font-sans leading-[1.45] text-(--sc-text-muted)">
					{message}
				</ToolSurface>
			)}

			{receipts.length > 0 && (
				<ToolSurface className="leading-[1.7]">
					{receipts.map(r => (
						<div key={r.to} className="flex items-center gap-2">
							<ToolColorDot color={r.outcome === "failed" ? "var(--sc-danger)" : "var(--sc-success)"} />
							<span className="text-(--sc-md-link)">→ {r.to}</span>
							<span className="text-(--sc-text-subtle)">{r.outcome ?? "sent"}</span>
							{r.error && <span className="truncate text-(--sc-danger)">{r.error}</span>}
						</div>
					))}
				</ToolSurface>
			)}

			{waited && (
				<ToolSurface className="rounded-(--sc-radius-md) py-1.5">
					<MessageLine message={waited} />
				</ToolSurface>
			)}

			{inbox.length > 0 && (
				<ToolSurface className="max-h-48 overflow-auto">
					{inbox.map((m, i) => (
						<div key={i} className="py-0.5">
							<MessageLine fallbackSender="?" message={m} />
						</div>
					))}
				</ToolSurface>
			)}

			{peers.length > 0 && (
				<ToolSurface className="max-h-48 overflow-auto leading-[1.7]">
					{peers.map(peer => (
						<div key={peer.id} className="flex items-center gap-2">
							<ToolColorDot color={dotColor(peer.state)} />
							<span className="font-semibold text-(--sc-text)">{peer.id}</span>
							{peer.agent && <span className="text-(--sc-text-subtle)">({peer.agent})</span>}
							{peer.unread != null && (
								<span className="rounded bg-(--sc-accent)/15 px-1 py-px text-omp-xxs font-semibold text-(--sc-accent)">
									{peer.unread}
								</span>
							)}
							{peer.state && (
								<span className="ml-auto text-omp-xs text-(--sc-text-subtle)">{stateLabel(peer.state)}</span>
							)}
						</div>
					))}
				</ToolSurface>
			)}

			{jobs.length > 0 && (
				<ToolSurface className="max-h-48 overflow-auto leading-[1.7]">
					{jobs.map(job => (
						<div key={job.id} className="flex items-center gap-2">
							<ToolColorDot color={dotColor(job.status)} />
							<span className="shrink-0 font-semibold text-(--sc-text)">{job.id}</span>
							{job.label && (
								<span className="min-w-0 flex-1 truncate text-(--sc-text-muted)" title={job.label}>
									{job.label}
								</span>
							)}
							{job.status === "stale" && (
								<span className="ml-auto shrink-0 text-omp-xs text-(--sc-warning)">
									{stateLabel(job.status)}
								</span>
							)}
							{job.durationMs != null && (
								<span className="shrink-0 text-omp-xs tabular-nums text-(--sc-text-subtle)">
									{formatDuration(job.durationMs)}
								</span>
							)}
						</div>
					))}
				</ToolSurface>
			)}

			{cancelled.length > 0 && (
				<ToolSurface className="leading-[1.7]">
					{cancelled.map(c => (
						<div key={c.id} className="flex items-center gap-2">
							<span className="font-semibold text-(--sc-text)">{c.id}</span>
							<span className="text-(--sc-text-subtle)">{stateLabel(c.status ?? "cancelled")}</span>
						</div>
					))}
				</ToolSurface>
			)}

			{procs.length > 0 && (
				<ToolSurface className="max-h-48 overflow-auto leading-[1.7]">
					{procs.map(proc => (
						<div key={proc.name} className="flex items-center gap-2">
							<ToolColorDot color={dotColor(proc.state)} />
							<span className="font-semibold text-(--sc-text)">{proc.name}</span>
							{proc.pid != null && (
								<span className="text-omp-xs text-(--sc-text-subtle)">
									{t("tools.hub.pid", { pid: proc.pid })}
								</span>
							)}
							{proc.exitCode != null && (
								<span className="text-omp-xs text-(--sc-text-subtle)">
									{t("tools.hub.exit", { code: proc.exitCode })}
								</span>
							)}
							{proc.restartCount != null && (
								<span className="text-omp-xs text-(--sc-text-subtle)">↻ {proc.restartCount}</span>
							)}
							{proc.state && (
								<span className="ml-auto text-omp-xs text-(--sc-text-subtle)">{stateLabel(proc.state)}</span>
							)}
						</div>
					))}
				</ToolSurface>
			)}

			{matched && (
				<div className="font-mono text-omp-sm text-(--sc-success)">
					{t("tools.hub.matched", { value: matched })}
				</div>
			)}

			{terminalRows.length > 0 && (
				<ToolTextPreview text={terminalRows.join("\n")} scrollClass="max-h-56 overflow-auto" />
			)}

			{!hasStructured && text && <ToolTextPreview text={text} isError={isError} />}
		</div>
	);
}
