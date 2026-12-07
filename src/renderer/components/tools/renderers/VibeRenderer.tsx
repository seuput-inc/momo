import { List, Rocket, Send, Skull, Tv } from "lucide-react";
import { cx, formatDuration, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useNowTick } from "../../../lib/now-tick";
import type { ToolRendererProps } from "../ToolCard";
import { ToolPreBox, ToolSurface, ToolTextPreview } from "./ToolTextPreview";
import {
	asNumber,
	asRecord,
	asString,
	asStringArray,
	effectiveResultFallback,
	mapDefined,
	ToolColorDot,
	ToolHeader,
	ToolTreeLine,
} from "./tool-frame";

/**
 * Vibe tools (vibe_spawn/vibe_send/vibe_wait/vibe_kill/vibe_list): the director's surface over
 * persistent worker sessions (packages/coding-agent/src/tools/vibe.ts).
 */

type VibeOp = "spawn" | "send" | "wait" | "kill" | "list";

interface VibeScreen {
	id: string;
	cli?: string;
	state?: string;
	model?: string;
	turns: number;
	queued: number;
	turnStartedAt?: number;
	turnMessage?: string;
	currentTool?: string;
	currentToolArgs?: string;
	lastIntent?: string;
	trace: string[];
	outputTail: string[];
	lastActivity?: string;
}

interface VibeSettled {
	id: string;
	jobId?: string;
	status?: string;
}

function asScreen(value: unknown): VibeScreen | undefined {
	const r = asRecord(value);
	const id = asString(r?.id);
	if (!r || id === undefined) return undefined;
	return {
		id,
		cli: asString(r.cli),
		state: asString(r.state),
		model: asString(r.model),
		turns: asNumber(r.turns) ?? 0,
		queued: asNumber(r.queued) ?? 0,
		turnStartedAt: asNumber(r.turnStartedAt),
		turnMessage: asString(r.turnMessage),
		currentTool: asString(r.currentTool),
		currentToolArgs: asString(r.currentToolArgs),
		lastIntent: asString(r.lastIntent),
		trace: asStringArray(r.trace),
		outputTail: asStringArray(r.outputTail),
		lastActivity: asString(r.lastActivity),
	};
}

function asSettled(value: unknown): VibeSettled | undefined {
	const r = asRecord(value);
	const id = asString(r?.id);
	return r && id !== undefined ? { id, jobId: asString(r.jobId), status: asString(r.status) } : undefined;
}

const STATE_COLOR: Record<string, string> = {
	running: "var(--sc-accent)",
	starting: "var(--sc-accent)",
	idle: "var(--sc-success)",
	dead: "var(--sc-text-subtle)",
};

const SETTLED_COLOR: Record<string, string> = {
	completed: "var(--sc-success)",
	failed: "var(--sc-danger)",
	cancelled: "var(--sc-warning)",
};

/** Locale key per session state; "running" reuses the shared subagent label. */
const STATE_LABEL_KEY: Record<string, string> = {
	running: "subagent.status.started",
	starting: "tools.vibe.state.starting",
	idle: "tools.vibe.state.idle",
	dead: "tools.vibe.state.dead",
};

/** Locale key per settled turn status, from the shared subagent labels. */
const SETTLED_LABEL_KEY: Record<string, string> = {
	completed: "subagent.status.completed",
	failed: "subagent.status.failed",
	cancelled: "subagent.status.cancelled",
};

const isLive = (screen: VibeScreen) => screen.state === "running" || screen.state === "starting";
const formatTurns = (screen: VibeScreen) => `${screen.turns}t${screen.queued > 0 ? `+${screen.queued}q` : ""}`;

/** One-line preview of the message typed into the mini composer. */
function composerLines(message: string): string[] {
	const lines = message.split(/\r?\n/).filter(line => line.trim().length > 0);
	return lines.length > 0 ? lines : [""];
}

/** Cli flavor badge (`fast` / `good`) — proper nouns, never translated. */
function CliBadge({ cli, live }: { cli: string; live?: boolean }) {
	return (
		<span
			className="rounded px-1 py-px font-mono text-omp-xxs font-semibold"
			style={{
				background: live ? "var(--sc-accent)" : "var(--sc-success)",
				color: "var(--sc-accent-fg)",
				opacity: 0.9,
			}}
		>
			{cli}
		</span>
	);
}

/** Composer card for spawn/send: the typed message + ack footer. */
function ComposerCard({ message, ack, ackColor }: { message: string; ack: string; ackColor: string }) {
	return (
		<div className="overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line)">
			<ToolSurface className="max-h-32 overflow-auto rounded-none py-1.5 leading-[1.5]">
				{composerLines(message).map((line, i) => (
					<div key={i} className="flex gap-1.5">
						<span className="shrink-0 font-semibold text-(--sc-accent)">{i === 0 ? ">" : " "}</span>
						<span className="whitespace-pre-wrap text-(--sc-tool-output)">{line}</span>
					</div>
				))}
			</ToolSurface>
			<div
				className="border-t border-(--sc-line) px-2 py-1 font-mono text-omp-xs font-medium"
				style={{ color: ackColor }}
			>
				{ack}
			</div>
		</div>
	);
}

const TRACE_CAP = 3;
const OUTPUT_CAP = 2;

/** One worker "TV": header + live tool trace + streamed text tail. */
function ScreenCard({ screen, now, settledStatus }: { screen: VibeScreen; now: number; settledStatus?: string }) {
	const t = useT();
	const live = isLive(screen);
	const stateColor = STATE_COLOR[screen.state ?? ""] ?? "var(--sc-text-subtle)";
	const settledColor = settledStatus ? (SETTLED_COLOR[settledStatus] ?? "var(--sc-warning)") : undefined;
	const detail = screen.lastIntent ?? screen.currentToolArgs;
	const trace = screen.trace.slice(-TRACE_CAP);
	const output = screen.outputTail.slice(-OUTPUT_CAP).filter(line => line.trim().length > 0);

	return (
		<div className="overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line)">
			<div className="flex flex-wrap items-center gap-1.5 border-b border-(--sc-line)/70 px-2 py-1 font-mono text-omp-xs">
				<ToolColorDot color={settledColor ?? stateColor} />
				{screen.cli && <CliBadge cli={screen.cli} live={live} />}
				<span className={cx("font-semibold", live ? "text-(--sc-accent)" : "text-(--sc-text)")}>{screen.id}</span>
				<span style={{ color: settledColor ?? stateColor }}>
					{settledStatus
						? t(SETTLED_LABEL_KEY[settledStatus] ?? "subagent.status.cancelled")
						: t(STATE_LABEL_KEY[screen.state ?? ""] ?? "tools.vibe.state.starting")}
				</span>
				<span className="text-(--sc-text-subtle) tabular-nums">{formatTurns(screen)}</span>
				{screen.turnStartedAt != null && live && (
					<span className="text-(--sc-text-subtle) tabular-nums">
						{formatDuration(Math.max(0, now - screen.turnStartedAt))}
					</span>
				)}
				{screen.model && <span className="truncate text-(--sc-text-subtle)">{screen.model}</span>}
			</div>
			<ToolSurface className="rounded-none leading-[1.55]">
				{live ? (
					<>
						{screen.turnMessage && (
							<div className="flex gap-1.5">
								<span className="shrink-0 font-semibold text-(--sc-accent)">&gt;</span>
								<span className="truncate text-(--sc-text-subtle)" title={screen.turnMessage}>
									{screen.turnMessage}
								</span>
							</div>
						)}
						{trace.map((line, i) => (
							<ToolTreeLine className="text-omp-sm leading-[1.55]" key={i}>
								<span className="truncate text-(--sc-text-subtle)" title={line}>
									{line}
								</span>
							</ToolTreeLine>
						))}
						{screen.currentTool ? (
							<ToolTreeLine className="text-omp-sm leading-[1.55]" markerClassName="text-(--sc-accent)">
								<span
									className="truncate text-(--sc-text-muted)"
									title={detail ? `${screen.currentTool}: ${detail}` : screen.currentTool}
								>
									{screen.currentTool}
									{detail && <span className="text-(--sc-text-subtle)">: {detail}</span>}
								</span>
							</ToolTreeLine>
						) : (
							screen.lastIntent && (
								<ToolTreeLine className="text-omp-sm leading-[1.55]" markerClassName="text-(--sc-accent)">
									<span className="truncate text-(--sc-text-muted)" title={screen.lastIntent}>
										{screen.lastIntent}
									</span>
								</ToolTreeLine>
							)
						)}
						{output.map((line, i) => (
							<div key={i} className="truncate pl-3 text-(--sc-text-muted)" title={line}>
								{line}
							</div>
						))}
					</>
				) : (
					screen.lastActivity && (
						<ToolTreeLine className="text-omp-sm leading-[1.55]">
							<span className="truncate text-(--sc-text-muted)" title={screen.lastActivity}>
								{screen.lastActivity}
							</span>
						</ToolTreeLine>
					)
				)}
			</ToolSurface>
			{settledStatus && (
				<div
					className="border-t border-(--sc-line) px-2 py-1 font-mono text-omp-xs font-medium"
					style={{ color: settledColor }}
				>
					{t("tools.vibe.turnSettled", {
						status: t(SETTLED_LABEL_KEY[settledStatus] ?? "subagent.status.cancelled"),
					})}
				</div>
			)}
		</div>
	);
}

/** vibe_list: the session table. */
function SessionTable({ screens }: { screens: VibeScreen[] }) {
	const t = useT();
	return (
		<ToolSurface className="max-h-56 overflow-auto leading-[1.7]">
			{screens.map(screen => {
				const stateColor = STATE_COLOR[screen.state ?? ""] ?? "var(--sc-text-subtle)";
				return (
					<div key={screen.id} className="flex items-center gap-2">
						<ToolColorDot color={stateColor} />
						<span className="shrink-0 font-semibold text-(--sc-text)">{screen.id}</span>
						{screen.cli && <CliBadge cli={screen.cli} live={isLive(screen)} />}
						<span className="shrink-0 text-omp-xs" style={{ color: stateColor }}>
							{t(STATE_LABEL_KEY[screen.state ?? ""] ?? "tools.vibe.state.starting")}
						</span>
						<span className="shrink-0 text-omp-xs text-(--sc-text-subtle) tabular-nums">
							{formatTurns(screen)}
						</span>
						{screen.model && <span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">{screen.model}</span>}
						{screen.lastActivity && (
							<span
								className="min-w-0 flex-1 truncate text-right text-omp-xs text-(--sc-text-muted)"
								title={screen.lastActivity}
							>
								{screen.lastActivity}
							</span>
						)}
					</div>
				);
			})}
		</ToolSurface>
	);
}

function VibeView(props: ToolRendererProps & { op: VibeOp }) {
	const { op, args, isError, isPartial } = props;
	const t = useT();
	const effective = effectiveResultFallback(props);
	const details = resultDetails(effective);
	const text = resultText(effective);

	const screens = mapDefined(details?.screens, asScreen);
	const spawned = asRecord(details?.spawned);
	const send = asRecord(details?.send);
	const wait = asRecord(details?.wait);
	const killed = asRecord(details?.killed);
	const settled = mapDefined(wait?.settled, asSettled);
	const settledById = new Map(settled.map(entry => [entry.id, entry.status] as const));
	const waiting = wait?.waiting === true;
	const timedOut = wait?.timedOut === true;
	const runningCount = screens.filter(isLive).length;

	// Live wall screens carry turn elapsed times — tick once a second while any
	// worker is on air so the durations stay fresh between partial emissions.
	const now = useNowTick(runningCount > 0);
	const Icon = op === "spawn" ? Rocket : op === "send" ? Send : op === "kill" ? Skull : op === "list" ? List : Tv;
	const sessionArg = asString(args.session) ?? "";
	const sessionsArg = asStringArray(args.sessions);
	const describe = (() => {
		switch (op) {
			case "spawn": {
				const name = asString(args.name);
				return t("tools.vibe.call.spawn", { cli: asString(args.cli) ?? "?" }) + (name ? ` · ${name}` : "");
			}
			case "send":
				return t("tools.vibe.call.send", { session: sessionArg || "?" });
			case "wait":
				return sessionsArg.length > 0
					? t("tools.vibe.call.waitOn", { sessions: sessionsArg.join(", ") })
					: t("tools.vibe.call.waitRunning");
			case "kill":
				return t("tools.vibe.call.kill", { session: sessionArg || "?" });
			case "list":
				return t("tools.vibe.call.list");
		}
	})();

	const composerOp = op === "spawn" || op === "send";
	const message = op === "spawn" ? asString(args.prompt) : asString(args.message);

	const ack = (() => {
		if (!composerOp || isError || (!isPartial && details == null)) return null;
		if (isPartial) {
			return {
				text: op === "spawn" ? t("tools.vibe.booting") : t("tools.vibe.delivering"),
				color: "var(--sc-text-subtle)",
			};
		}
		if (op === "send") {
			const mode = asString(send?.mode);
			if (mode === "steered") return { text: t("tools.vibe.steered"), color: "var(--sc-success)" };
			if (mode === "queued") return { text: t("tools.vibe.queued"), color: "var(--sc-warning)" };
		}
		const jobId = asString((op === "spawn" ? spawned : send)?.jobId);
		return {
			text: jobId ? t("tools.vibe.turnStartedJob", { jobId }) : t("tools.vibe.turnStarted"),
			color: "var(--sc-success)",
		};
	})();

	const killedId = asString(killed?.id) ?? sessionArg;
	const showWall = (op === "wait" || op === "list") && screens.length > 0;
	const hasStructured = composerOp ? ack != null : showWall || (op === "kill" && killed != null);

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Icon className="size-(--sc-icon-sm) shrink-0 text-(--sc-status-subagents)" />
				<span className="font-semibold text-(--sc-text)">vibe</span>
				<span className="min-w-0 truncate text-(--sc-text-muted)" title={describe}>
					{describe}
				</span>
				{op === "wait" && waiting && !isError && (
					<span className="ml-auto shrink-0 text-omp-xs text-(--sc-accent)">{t("tools.vibe.watching")}</span>
				)}
			</ToolHeader>

			{composerOp && message != null && ack && (
				<ComposerCard message={message} ack={ack.text} ackColor={ack.color} />
			)}
			{composerOp && message == null && ack && (
				<div className="font-mono text-omp-xs font-medium" style={{ color: ack.color }}>
					{ack.text}
				</div>
			)}

			{op === "wait" && (runningCount > 0 || settled.length > 0 || timedOut) && (
				<div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 font-mono text-omp-xs">
					{runningCount > 0 && (
						<span className="text-(--sc-accent)">{t("tools.vibe.onAir", { count: runningCount })}</span>
					)}
					{settled.length > 0 && (
						<span className="text-(--sc-success)">{t("tools.vibe.settled", { count: settled.length })}</span>
					)}
					{timedOut && <span className="text-(--sc-warning)">{t("tools.vibe.timedOut")}</span>}
				</div>
			)}

			{op === "wait" && showWall && (
				<div className="flex max-h-72 flex-col gap-1.5 overflow-auto">
					{screens.map(screen => (
						<ScreenCard key={screen.id} now={now} screen={screen} settledStatus={settledById.get(screen.id)} />
					))}
				</div>
			)}

			{op === "wait" && !isPartial && text.trim() && <ToolPreBox className="max-h-40 overflow-auto" text={text} />}

			{op === "list" && showWall && <SessionTable screens={screens} />}

			{op === "kill" && killed != null && (
				<div className="flex flex-col gap-0.5">
					<div className="flex items-center gap-2 font-mono text-omp-sm">
						<span className="font-semibold text-(--sc-text)">
							{t("tools.vibe.killed", { id: killedId || "?" })}
						</span>
						{killed.cancelledTurn === true && (
							<span className="rounded bg-(--sc-warning)/15 px-1 py-px text-omp-xxs font-semibold text-(--sc-warning)">
								{t("tools.vibe.cancelledTurn")}
							</span>
						)}
					</div>
					{killedId && (
						<div className="font-mono text-omp-xs text-(--sc-text-subtle)">
							{t("tools.vibe.transcriptNote", { id: killedId })}
						</div>
					)}
				</div>
			)}

			{(!hasStructured || isError) && text && <ToolTextPreview text={text} isError={isError} />}
		</div>
	);
}

const makeVibeRenderer = (op: VibeOp) => (props: ToolRendererProps) => <VibeView {...props} op={op} />;

export const VibeSpawnRenderer = makeVibeRenderer("spawn");
export const VibeSendRenderer = makeVibeRenderer("send");
export const VibeWaitRenderer = makeVibeRenderer("wait");
export const VibeKillRenderer = makeVibeRenderer("kill");
export const VibeListRenderer = makeVibeRenderer("list");
