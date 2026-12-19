import { AppWindow } from "lucide-react";
import { memo, type ReactNode, useMemo, useRef } from "react";
import { AnsiText, hasAnsi } from "../../../lib/ansi";
import { cx, extractImageDataUrls, formatDuration, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { devServerUrl } from "../../../lib/panel-auto-open";
import { PREVIEW_SCROLL_MD } from "../../../lib/preview";
import { detectLocalPreviewUrls } from "../../../lib/preview-browser";
import { devServerOrigin, useDevServerAnswers } from "../../../stores/dev-server-answers";
import { useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { useUiStore } from "../../../stores/ui";
import { LinkButton } from "../../common";
import { ResultImages } from "../media/ResultImages";
import type { ToolRendererProps } from "../ToolCard";
import { type LiveLines, liveBlocks, splitLiveLines } from "./live-lines";
import { describeTruncation, stripGeneratedOutputNotice, TruncationNote, type TruncationNotice } from "./output-meta";
import { asNumber, asRecord, asString, effectiveResult } from "./tool-frame";

function BashOutput({ text }: { text: string }) {
	const openPreview = useUiStore(s => s.openPreview);
	if (!useWorkspaceAccess()) return hasAnsi(text) ? <AnsiText text={text} /> : text;
	if (hasAnsi(text)) {
		const urls = detectLocalPreviewUrls(text);
		return (
			<span
				onClickCapture={event => {
					const anchor = event.target instanceof Element ? event.target.closest("a") : null;
					const url = anchor?.getAttribute("href");
					if (!url || !detectLocalPreviewUrls(url).length) return;
					event.preventDefault();
					event.stopPropagation();
					openPreview(url);
				}}
			>
				<AnsiText text={text} />
				{urls.map(url => (
					<a
						key={url}
						href={url}
						className="mt-1 block underline underline-offset-2"
						onClick={event => {
							event.preventDefault();
							openPreview(url);
						}}
					>
						{url}
					</a>
				))}
			</span>
		);
	}
	return text.split(/(https?:\/\/[^\s<>\x1b"'`]+)/g).map((part, index) => {
		const url = detectLocalPreviewUrls(part)[0];
		if (!url) return part;
		return (
			<a
				key={index}
				href={url}
				className="underline underline-offset-2 focus-visible:outline focus-visible:outline-(--sc-focus-ring)"
				onClick={event => {
					event.preventDefault();
					openPreview(url);
				}}
			>
				{part}
			</a>
		);
	});
}

/**
 * One live terminal line. Lines that did not change skip rendering while output streams in,
 * and only a line that arrived while the surface was on screen plays the arrival mark: a
 * surface mounting with a long log already in it (a tab switch, a lane taking the stage)
 * would otherwise start one animation per line.
 */
const LiveLine = memo(function LiveLine({ text, arrived }: { text: string; arrived: boolean }) {
	return (
		<span className="omp-bash-line" data-arrived={arrived || undefined}>
			<BashOutput text={text} />
		</span>
	);
});

interface LiveBlockProps {
	/** The snapshot's complete lines and their numbers; this block draws `[from, to)` of them. */
	lines: readonly string[];
	ids: readonly number[];
	from: number;
	to: number;
	/** The open last line when this block holds it, else null. */
	tail: string | null;
	tailId: number;
	/** Lines numbered from here on arrived while the surface was on screen. */
	arrivedFrom: number;
}

/**
 * Whether a block would draw the same lines again. Lines are numbered for as long as they stay
 * (live-lines.ts), so a block whose lines all stand compares equal and is skipped: an update draws
 * only the block it changed, never every line of a long log.
 */
export function sameLiveBlock(a: LiveBlockProps, b: LiveBlockProps): boolean {
	const length = a.to - a.from;
	if (a.tail !== b.tail || a.arrivedFrom !== b.arrivedFrom || length !== b.to - b.from) return false;
	if (a.tail !== null && a.tailId !== b.tailId) return false;
	// The arrays only ever grow past a snapshot's lines, so one range of the same arrays holds the same lines.
	if (a.lines === b.lines && a.ids === b.ids && a.from === b.from) return true;
	for (let index = 0; index < length; index++) {
		if (a.lines[a.from + index] !== b.lines[b.from + index] || a.ids[a.from + index] !== b.ids[b.from + index]) {
			return false;
		}
	}
	return true;
}

/** One block of live lines (live-lines.ts `liveBlocks`): its rows sit straight in the terminal, as before. */
const LiveBlockLines = memo(function LiveBlockLines({
	lines,
	ids,
	from,
	to,
	tail,
	tailId,
	arrivedFrom,
}: LiveBlockProps) {
	const rows: ReactNode[] = [];
	for (let index = from; index < to; index++) {
		const id = ids[index] ?? 0;
		rows.push(<LiveLine key={id} text={lines[index] ?? ""} arrived={id >= arrivedFrom} />);
	}
	if (tail !== null) rows.push(<LiveLine key={tailId} text={tail} arrived={tailId >= arrivedFrom} />);
	return rows;
}, sameLiveBlock);

/**
 * A live terminal's lines. Every line stays in the document, so a reader who scrolls back reads the
 * whole log and a selection copies all of it; only the block an update touched draws again.
 */
function LiveTerminalLines({ lines, arrivedFrom }: { lines: LiveLines; arrivedFrom: number }) {
	return liveBlocks(lines).map(block => (
		<LiveBlockLines
			key={block.key}
			lines={lines.lines}
			ids={lines.ids}
			from={block.from}
			to={block.to}
			tail={block.holdsTail ? lines.tail : null}
			tailId={lines.tailId}
			arrivedFrom={arrivedFrom}
		/>
	));
}

interface LiveOutput {
	callId: string | undefined;
	lines: LiveLines;
	/** The first line number that arrived while the output showed: lines complete when it first showed play no mark. */
	arrivedFrom: number;
}

/**
 * A live surface's lines, split once per update from the previous update's (live-lines.ts). Another call's output, or
 * output that shows again after none, starts afresh: its lines are not numbered on from what showed before, and the
 * lines it brings with it do not count as arriving. The open last line still does.
 */
function useLiveLines(text: string | null, callId: string | undefined): LiveOutput | null {
	const last = useRef<LiveOutput | null>(null);
	if (text === null) {
		last.current = null;
		return null;
	}
	const previous = last.current?.callId === callId ? last.current : null;
	const lines = splitLiveLines(text, previous?.lines);
	last.current = { callId, lines, arrivedFrom: previous ? previous.arrivedFrom : lines.tailId };
	return last.current;
}
/**
 * Bash wire shape: `{ content: [{ type: "text", text }], details }` where
 * `details` is `BashToolDetails` (packages/coding-agent/src/tools/bash.ts):
 *   { meta?: { truncation? }, timeoutSeconds?, requestedTimeoutSeconds?,
 *     timeoutDisabled?, wallTimeMs?, exitCode?, timedOut?, terminalId?,
 *     async?: { state, jobId } }
 * The text body carries the combined stdout/stderr stream plus LLM-facing
 * trailer notices (background / timeout / truncation / exit code / wall time /
 * raw artifact). Strip those notices and re-state them from `details`: exit,
 * elapsed and timeout as badges on the command line, the rest as a quiet note.
 */

export interface BashParsed {
	output: string;
	exitCode: number | null;
	/** Stock's measured wall time; shown as the elapsed badge beside the command. */
	wallTimeMs: number | null;
	timedOut: boolean;
	backgrounded: string | null;
	clamped: { timeout: number; requested: number } | null;
	artifactId: string | null;
	truncation: TruncationNotice | null;
}

/**
 * Trailer notices the agent appends to the text body. Matched by anchored
 * regex rather than the exact mirror strings: the `details` block decides
 * WHETHER a notice exists (only strip when the wire carries the field), the
 * pattern tolerates rewording on the agent side. Each pattern takes stock's
 * bracketed wording from omp 19.5 (`[exit code N]`, `[took 1.23s]`,
 * `[timeout clamped: 999s → 5s]`, `[timed out after 5s]`; tools/details/bash.ts)
 * and the older sentences a saved session still holds. Wire append order
 * (bash.ts + enforceInlineByteCap + wrappedExecute): wall time first, then
 * intermediate notices (timeout clamp, pty, truncation), then the exit-code
 * line, then — when the inline byte cap spills — the
 * `[raw output: local://N.log]` footer, and finally wrappedExecute's
 * `[Showing …]` limit line OUTERMOST. Strip in reverse wire order so each
 * end-anchored match sees the real end of the text.
 */
const EXIT_CODE_NOTICE_RE = /\n?(?:Command exited with code -?\d+|\[exit code -?\d+\])\s*$/;
const TIMED_OUT_NOTICE_RE = /\n?\[(?:Command timed out(?: after \d+ seconds)?|timed out(?: after \d+s)?)\]\s*$/;
const TIMEOUT_CLAMP_NOTICE_RE =
	/\n?(?:Timeout clamped to \d+s \(requested \d+s; [^)\n]*\)\.|\[timeout clamped: \d+s → \d+s\])/;
const WALL_TIME_NOTICE_RE = /\n?(?:Wall time: \d+(?:\.\d+)? seconds|\[took \d+(?:\.\d+)?s\])/;

function stripTrailer(text: string, re: RegExp): string {
	return text.replace(re, "").trimEnd();
}

/**
 * Stock's background-job footer is one line: `[backgrounded as <id>` then `,` or a space (its reason) from omp
 * 19.5, `Backgrounded as job <id>` then `;` or a space (its deadline) before, as a saved session still holds. A
 * renderer copy of the background-notice `stripTrailingNotice` in pi-coding-agent ui/tools/bash.tsx `stripNotices`:
 * its matcher is inline and the renderer cannot import stock. bash-notice-stock.test.ts pins it to every notice
 * stock's `formatBackgroundNotice` (tools/details/bash.ts) writes.
 */
export function stripBackgroundNotice(text: string, jobId: string): string {
	const trimmed = text.trimEnd();
	const lineStart = trimmed.lastIndexOf("\n") + 1;
	const footer = (prefix: string, ends: string) =>
		trimmed.startsWith(prefix, lineStart) && ends.includes(trimmed[lineStart + prefix.length] ?? "\n");
	return footer(`[backgrounded as ${jobId}`, ", ") || footer(`Backgrounded as job ${jobId}`, "; ")
		? trimmed.slice(0, lineStart).trimEnd()
		: text;
}

/** Strip the LAST occurrence of a non-terminal notice (wall time). */
function stripLastOccurrence(text: string, re: RegExp): string {
	const matches = [...text.matchAll(new RegExp(re.source, "g"))];
	if (matches.length === 0) return text;
	const last = matches[matches.length - 1];
	const index = last.index ?? 0;
	return (text.slice(0, index) + text.slice(index + last[0].length)).trimEnd();
}

/**
 * The raw-output footer: `artifact://N` up to omp 18, the `local://N.log` spill from omp 19, with its `:raw` read
 * selector from omp 19.5 (output-meta-format.ts `formatRawOutputNotice`).
 */
const RAW_ARTIFACT_RE = /\n?\[raw output: (?:artifact:\/\/(\d+)|local:\/\/(\d+)\.log(?::raw)?)\]\s*$/;

/**
 * What one result object says, read once: the live stage asks whether a command is still silent and its renderer
 * draws the same result in the same frame, and a running command's partial result is read again on every render.
 * Results are wire objects the stores never change, so a result keeps its reading for as long as it lives.
 */
interface BashReading {
	parsed: BashParsed;
	images: string[] | null;
}
const readings = new WeakMap<object, BashReading>();

function readingOf(result: unknown): BashReading {
	if (result === null || typeof result !== "object") return { parsed: parseBashOutput(result), images: null };
	let reading = readings.get(result);
	if (!reading) {
		reading = { parsed: parseBashOutput(result), images: null };
		readings.set(result, reading);
	}
	return reading;
}

/** A bash result's output without the notices stock appended, and what they said (bash-notice-stock.test.ts). */
export function parseBashResult(result: unknown): BashParsed {
	return readingOf(result).parsed;
}

/** The pictures a bash result carries, read once per result like its text. */
function bashImages(result: unknown): string[] {
	const reading = readingOf(result);
	reading.images ??= extractImageDataUrls(result);
	return reading.images;
}

function parseBashOutput(result: unknown): BashParsed {
	const details = resultDetails(result);
	let text = resultText(result);

	const wallTimeMs = asNumber(details?.wallTimeMs);
	const exitCode = asNumber(details?.exitCode) ?? null;
	const timedOut = details?.timedOut === true;
	const timeoutSeconds = asNumber(details?.timeoutSeconds);
	const requestedTimeoutSeconds = asNumber(details?.requestedTimeoutSeconds);
	const asyncInfo = asRecord(details?.async);
	const backgroundJobId = asString(asyncInfo?.jobId);
	const meta = asRecord(details?.meta);
	const truncation = asRecord(meta?.truncation);

	// Strip trailer notices only when `details` confirms they were appended;
	// re-stated below from the structured fields instead. Reverse wire order:
	// wrappedExecute's notice, then the artifact footer, then the inner
	// timeout/background/exit/clamp/wall lines.
	if (meta) text = stripGeneratedOutputNotice(text);
	let artifactId = asString(details?.artifactId) ?? asString(truncation?.artifactId);
	let footer = Boolean(artifactId);
	const stripArtifact = () => {
		const match = footer ? text.match(RAW_ARTIFACT_RE) : null;
		if (!match) return;
		artifactId = match[1] ?? match[2];
		text = text.slice(0, match.index).trimEnd();
		footer = false;
	};
	stripArtifact();
	if (timedOut) text = stripTrailer(text, TIMED_OUT_NOTICE_RE);
	const backgrounded = asyncInfo?.state === "running" && backgroundJobId ? backgroundJobId : null;
	if (backgrounded) text = stripBackgroundNotice(text, backgrounded);
	if (exitCode != null) text = stripTrailer(text, EXIT_CODE_NOTICE_RE);
	const clamped =
		timeoutSeconds != null && requestedTimeoutSeconds != null && requestedTimeoutSeconds !== timeoutSeconds
			? { timeout: timeoutSeconds, requested: requestedTimeoutSeconds }
			: null;
	if (clamped) text = stripLastOccurrence(text, TIMEOUT_CLAMP_NOTICE_RE);
	if (wallTimeMs != null) text = stripLastOccurrence(text, WALL_TIME_NOTICE_RE);
	// From omp 19.5 stock's own card strips the raw-output footer last (ui/tools/bash.tsx `stripNotices`): it may sit
	// above the notices just removed.
	stripArtifact();

	return {
		output: text.trimEnd(),
		exitCode,
		wallTimeMs: wallTimeMs ?? null,
		timedOut,
		backgrounded,
		clamped,
		artifactId: artifactId ?? null,
		truncation: truncation ? describeTruncation(truncation) : null,
	};
}

/**
 * What a command printed, as the live stage shows it: without the command line a shell echoed
 * first and without stock's "(no output)" stand-in for a command that printed nothing (bash.ts; "(no output, exit
 * code 0)" for a clean exit from omp 19.5).
 */
function liveOutputOf(command: string, output: string): string {
	const echo = [`${command}\n`, `$ ${command}\n`].find(prefix => output.startsWith(prefix));
	const shown = echo ? output.slice(echo.length) : output;
	return shown === "(no output)" || shown === "(no output, exit code 0)" ? "" : shown;
}

/** A command that has printed nothing (yet): the live stage shows its command line alone. */
export function isSilentCommand(args: Record<string, unknown>, result: unknown): boolean {
	const command = asString(args.command) ?? "";
	return (
		command !== "" && liveOutputOf(command, parseBashResult(result).output) === "" && bashImages(result).length === 0
	);
}

/**
 * Bash: command line with exit and elapsed badges, terminal-style output, then any job/artifact note. Under a row
 * that shows the whole command (`rowShowsTarget`) the command line keeps only its badges; the elapsed badge stays,
 * since it is the command's own wall time and the row's time also counts the model's turn before it.
 */
export function BashRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial, livePreview, rowShowsTarget } = props;
	const t = useT();
	const command = asString(args.command) ?? "";
	const effective = effectiveResult(props);
	const parsed = parseBashResult(effective);
	const notes = [
		parsed.backgrounded ? t("tools.bash.background", { id: parsed.backgrounded }) : null,
		parsed.clamped ? t("tools.bash.timeoutClamped", parsed.clamped) : null,
		parsed.artifactId ? t("tools.bash.artifact", { id: parsed.artifactId }) : null,
	].filter(note => note !== null);
	const images = bashImages(effective);
	const hasOutput = parsed.output.length > 0;
	const liveOutput = livePreview ? liveOutputOf(command, parsed.output) : parsed.output;
	// A server the command started: offered as a quiet link once it ended, never opened by itself (panel-auto-open.ts
	// is opt-in). Not looked for while the command streams: the link waits for its end anyway.
	const workspace = useWorkspaceAccess();
	const devServer = useMemo(
		() => (!workspace || isPartial ? null : devServerUrl({ toolName: "bash", command, text: parsed.output })),
		[workspace, isPartial, command, parsed.output],
	);
	const serverStopped = useDevServerAnswers(state => {
		const origin = devServer ? devServerOrigin(devServer) : null;
		return origin !== null && state.refused[origin] === true;
	});
	// Nothing printed yet: the live stage shows the command line alone, never an empty terminal.
	const silent = !!livePreview && command !== "" && liveOutput === "" && images.length === 0;
	const liveLines = useLiveLines(livePreview ? liveOutput : null, props.toolCallId);
	const running = isPartial && parsed.exitCode == null && parsed.wallTimeMs == null;
	// The row says a one-line command: the prompt line then stays only for its badges.
	const rowShowsCommand = rowShowsTarget === true && !command.trim().includes("\n");
	const prompt =
		command !== "" &&
		(!rowShowsCommand || parsed.timedOut || parsed.exitCode != null || parsed.wallTimeMs != null || running);
	// A finished command that printed nothing and whose row already says it would open to nothing.
	const nothing =
		!prompt && !hasOutput && !livePreview && !isPartial && !isError && images.length === 0 && notes.length === 0;

	return (
		<div className="flex flex-col gap-1.5">
			{/* One framed terminal surface: the command line, then its output under a hairline. */}
			<div
				className={cx(
					"omp-bash-terminal rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-sidebar) font-mono text-sc-sm",
					// `clip`, not `hidden`: the live command line sticks to the scrolling surface above it.
					livePreview ? "omp-bash-live overflow-clip" : "overflow-hidden",
				)}
				data-silent={silent || undefined}
			>
				{/* A call whose arguments are still streaming has no command yet: no bare `$`. */}
				{prompt ? (
					<div className="omp-bash-prompt flex items-center gap-2 bg-(--sc-surface-elevated) px-2.5 py-1.5 leading-normal">
						{rowShowsCommand ? null : (
							<>
								<span aria-hidden className="shrink-0 select-none text-(--sc-text-subtle)">
									$
								</span>
								<span className="min-w-0 flex-1 whitespace-pre-wrap break-all text-(--sc-text)">{command}</span>
							</>
						)}
						{parsed.timedOut && (
							<span className="omp-bash-badge shrink-0 rounded-(--sc-radius-xs) bg-(--sc-warning-soft) px-1.5 py-0.5 text-sc-2xs font-medium text-(--sc-warning-on-soft)">
								{t("tools.bash.timedOut")}
							</span>
						)}
						{parsed.exitCode != null && (
							<span
								className={cx(
									"omp-bash-badge shrink-0 rounded-(--sc-radius-xs) px-1.5 py-0.5 text-sc-2xs font-medium tabular-nums",
									parsed.exitCode === 0 && !isError
										? "bg-(--sc-success-soft) text-(--sc-success-on-soft)"
										: "bg-(--sc-danger-soft) text-(--sc-danger-on-soft)",
								)}
							>
								{t("tools.bash.exit", { code: parsed.exitCode })}
							</span>
						)}
						{parsed.wallTimeMs != null && (
							<span
								className="omp-bash-elapsed shrink-0 text-sc-2xs tabular-nums text-(--sc-text-subtle)"
								title={t("tools.bash.wallTime")}
							>
								{formatDuration(parsed.wallTimeMs)}
							</span>
						)}
						{running && (
							<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">{t("tools.bash.running")}</span>
						)}
					</div>
				) : null}
				{(hasOutput || livePreview) && !silent && (
					<div
						className={cx(
							"omp-bash-output px-2.5 py-1.5 leading-normal text-(--sc-tool-output)",
							prompt && "border-t border-(--sc-line)",
							// Live, the stage is the one scroller (work-card.css): a capped box inside it scrolled on its own,
							// out of reach of the stage's follow and of the reader's scroll there.
							!livePreview && PREVIEW_SCROLL_MD,
						)}
					>
						<div className="whitespace-pre-wrap">
							{liveLines ? (
								<LiveTerminalLines lines={liveLines.lines} arrivedFrom={liveLines.arrivedFrom} />
							) : (
								<BashOutput text={parsed.output} />
							)}
						</div>
					</div>
				)}
				{nothing ? (
					<div className="px-2.5 py-1.5 leading-normal text-(--sc-text-muted)">{t("chat.exec.noOutput")}</div>
				) : null}
			</div>
			{devServer && !isPartial && (
				<LinkButton
					className={cx(
						"omp-bash-open-preview inline-flex w-fit items-center gap-1 text-sc-xs",
						serverStopped && "text-(--sc-text-subtle)",
					)}
					data-bash-open-preview
					data-server-stopped={serverStopped || undefined}
					onClick={() => useUiStore.getState().openPreview(devServer)}
					title={serverStopped ? t("tools.bash.serverStoppedTitle", { url: devServer }) : devServer}
				>
					<AppWindow aria-hidden className="size-(--sc-icon-sm)" />
					{t(serverStopped ? "tools.bash.openPreviewStopped" : "tools.bash.openPreview")}
				</LinkButton>
			)}
			<ResultImages images={images} livePreview={livePreview} />
			{notes.length > 0 && (
				<div className="omp-bash-notes text-sc-xs text-(--sc-text-subtle)">{notes.join(" · ")}</div>
			)}
			{parsed.truncation && <TruncationNote notice={parsed.truncation} />}
			{isError && !hasOutput && <div className="text-sc-sm text-(--sc-danger)">{t("tools.bash.failed")}</div>}
		</div>
	);
}
