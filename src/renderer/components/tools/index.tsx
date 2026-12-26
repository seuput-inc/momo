import {
	AppWindow,
	Ban,
	BookMarked,
	BookOpen,
	Bot,
	Braces,
	Brain,
	Bug,
	CheckCheck,
	ClipboardList,
	Code2,
	FileCode2,
	FilePlus2,
	FileSearch,
	FileText,
	Flag,
	FolderSearch,
	GitPullRequest,
	Globe,
	History,
	Hourglass,
	ImagePlus,
	ListTodo,
	type LucideIcon,
	MessageCircleQuestion,
	MessageSquareWarning,
	MousePointer2,
	Network,
	Pencil,
	Plug,
	Search,
	SearchCode,
	Send,
	ShieldCheck,
	Sparkles,
	StickyNote,
	Target,
	Terminal,
	Volume2,
	Wrench,
} from "lucide-react";
import { type ComponentType, type ReactNode, Suspense } from "react";
import { A2UI_TOOL, a2uiToolArgs } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { AGENT_CONTROL_TOOLS } from "../../../shared/agent-control";
import { agentDesktopCommand, agentDesktopSummary, isAgentDesktopTool } from "../../lib/agent-desktop-name";
import { idleChunk, lazyChunk } from "../../lib/chunk-load";
import { cx, resultDetails, resultText, sanitizeToolText } from "../../lib/format";
import { translate } from "../../lib/i18n";
import { learningActivity } from "../../lib/learning-activity";
import { GLOB_PREVIEW_PATHS, GREP_PREVIEW_MATCHES, PREVIEW_HEIGHT_MD, PREVIEW_SCROLL_SM } from "../../lib/preview";
import { decodeXdevPayload, xdevDispatch, xdevInnerResult, xdevWriteTarget } from "../../lib/xdev";
import { Skeleton } from "../common";
import {
	acpFileTitlePath,
	editArgumentPaths,
	editArgumentSummary,
	hasUriScheme,
	projectPath,
	replacementEdit,
} from "./edit-args";
import { BashRenderer } from "./renderers/BashRenderer";
import { GenericRenderer } from "./renderers/GenericRenderer";
import { MCP_TOOL_NAME_PREFIX, McpRenderer, parseMcpToolName } from "./renderers/McpRenderer";
import { ReadRenderer } from "./renderers/ReadRenderer";
import { ThinkRenderer } from "./renderers/ThinkRenderer";
import { ToolSurface } from "./renderers/ToolTextPreview";
import {
	asArray,
	asRecord,
	asString,
	clipText,
	effectiveResult,
	idleRenderer,
	ToolHeader as RendererHeader,
} from "./renderers/tool-frame";
import type { ToolRendererProps } from "./ToolCard";

export type { ToolRendererProps };

/** Clipped by CSS, but a megabyte of pasted text must not enter the DOM. */
const CARD_TEXT_MAX_CHARS = 160;
const clipCardText = (text: string) => clipText(text, CARD_TEXT_MAX_CHARS);

// The bodies few first screens show open, as one chunk. A row reads the same without it: its header is built here.
const loadOccasional = () => import("./renderers/occasional-renderers");
const AskRenderer = idleRenderer(() => loadOccasional().then(m => m.AskRenderer));
const AstEditRenderer = idleRenderer(() => loadOccasional().then(m => m.AstEditRenderer));
const BrowserRenderer = idleRenderer(() => loadOccasional().then(m => m.BrowserRenderer));
const ComputerRenderer = idleRenderer(() => loadOccasional().then(m => m.ComputerRenderer));
const DeviceNoteRenderer = idleRenderer(() => loadOccasional().then(m => m.DeviceNoteRenderer));
const EvalRenderer = idleRenderer(() => loadOccasional().then(m => m.EvalRenderer));
const GoalRenderer = idleRenderer(() => loadOccasional().then(m => m.GoalRenderer));
const ImageRenderer = idleRenderer(() => loadOccasional().then(m => m.ImageRenderer));
const MemoryRenderer = idleRenderer(() => loadOccasional().then(m => m.MemoryRenderer));
const ResolveRenderer = idleRenderer(() => loadOccasional().then(m => m.ResolveRenderer));
const TodoRenderer = idleRenderer(() => loadOccasional().then(m => m.TodoRenderer));
const WebSearchRenderer = idleRenderer(() => loadOccasional().then(m => m.WebSearchRenderer));
const YieldRenderer = idleRenderer(() => loadOccasional().then(m => m.YieldRenderer));

/** Loads them now; also run in the first idle moment after start. */
export const preloadOccasionalRenderers = (): Promise<unknown> =>
	Promise.all(
		[
			AskRenderer,
			AstEditRenderer,
			BrowserRenderer,
			ComputerRenderer,
			DeviceNoteRenderer,
			EvalRenderer,
			GoalRenderer,
			ImageRenderer,
			MemoryRenderer,
			ResolveRenderer,
			TodoRenderer,
			WebSearchRenderer,
			YieldRenderer,
		].map(renderer => renderer.preload()),
	);

/** Device writes whose payload is prose (a plan, an issue report) rather than JSON arguments. */
const NOTE_DEVICES: Record<string, ComponentType<ToolRendererProps>> = {
	propose: (props: ToolRendererProps) => <DeviceNoteRenderer {...props} markdown />,
	report_issue: DeviceNoteRenderer,
};

/**
 * `write` carries two different things: a file write, and the device call the
 * sidecar routes through it (`write xd://<tool>`, see `lib/xdev`). A device call
 * must render as the tool that ran — otherwise a plan resolution, a security
 * scan or an MCP call shows up as a file write with a line count and the
 * outcome disappears entirely.
 */
function WriteRendererOrDevice(props: ToolRendererProps) {
	const { args, result, isError, isPartial, partialResult, interrupted } = props;
	const device = xdevWriteTarget(args);
	if (!device) return <WriteRenderer {...props} />;

	const envelope = isPartial ? partialResult : result;
	const dispatch = xdevDispatch(envelope);
	// No dispatch metadata: the payload is still streaming, or the write failed
	// before reaching a device. Show the request as key/value rows rather than a
	// file-write card — the wrapped tool has produced no verdict to render.
	if (!dispatch) {
		const raw = typeof args.content === "string" ? args.content : "";
		const decoded = decodeXdevPayload(raw);
		// Prose devices stream plain text, not JSON: show the text as it arrives.
		const NoteRenderer = NOTE_DEVICES[device];
		if (NoteRenderer) {
			return (
				<NoteRenderer
					args={Object.keys(decoded).length > 0 ? decoded : { content: raw }}
					isError={isError}
					isPartial={isPartial}
					result={envelope}
				/>
			);
		}
		return (
			<GenericRenderer
				args={Object.keys(decoded).length > 0 ? decoded : { content: clipCardText(raw) }}
				isPartial={isPartial}
				result={envelope}
			/>
		);
	}
	if (dispatch.mode === "help") return <GenericRenderer args={{}} result={envelope} />;

	const name = dispatch.tool || device;
	// `xd://write` dispatches the write tool itself; delegating would recurse.
	const Renderer = name === "write" ? GenericRenderer : getToolRenderer(name);
	const inner = xdevInnerResult(envelope, dispatch);
	return (
		<Renderer
			args={dispatch.args ?? decodeXdevPayload(args.content)}
			interrupted={interrupted}
			isError={isError}
			isPartial={isPartial}
			partialResult={inner}
			result={inner}
		/>
	);
}

interface CommandExecution {
	tool: string;
	mode: "execute";
	exitCode: number;
	args: Record<string, unknown>;
	inner?: unknown;
}

function isCommandExecution(value: unknown): value is CommandExecution {
	return (
		typeof value === "object" &&
		value !== null &&
		"mode" in value &&
		value.mode === "execute" &&
		"tool" in value &&
		typeof value.tool === "string" &&
		"exitCode" in value &&
		typeof value.exitCode === "number" &&
		"args" in value &&
		typeof value.args === "object" &&
		value.args !== null &&
		!Array.isArray(value.args)
	);
}

function BashWithCommands(props: ToolRendererProps) {
	const commands = resultDetails(props.isPartial ? props.partialResult : props.result)?.toolCommands;
	if (!Array.isArray(commands)) return <BashRenderer {...props} />;
	// stdout, images and the outer exit code belong to the whole shell, not to any individual command.
	return (
		<>
			<BashRenderer {...props} />
			{commands.map((command: unknown, index) => {
				if (!isCommandExecution(command) || command.tool === "bash") return null;
				// Without inner details a search renderer, for example, would invent "no matches".
				const resolution = command.tool === "resolve" || command.tool === "reject";
				const Renderer =
					command.inner != null || resolution || Object.hasOwn(NOTE_DEVICES, command.tool)
						? getToolRenderer(command.tool)
						: GenericRenderer;
				const failed = !props.isPartial && command.exitCode !== 0;
				const inner = command.inner == null ? undefined : { details: command.inner, content: [] };
				return (
					<div className="mt-1.5" key={`${index}:${command.tool}`}>
						<div className="text-sc-xs text-(--sc-text-subtle)">
							{command.tool}
							{failed && !resolution && (
								<span className="ml-1 text-(--sc-danger)">{translate("tools.status.failed")}</span>
							)}
						</div>
						<Renderer
							args={command.args}
							result={inner}
							partialResult={inner}
							isPartial={props.isPartial}
							isError={failed}
						/>
					</div>
				);
			})}
		</>
	);
}

// Their own chunk: a file change's body (and lib/diff with it) shows only once its row opens or the work card's live
// surface draws it, so it stays off the paired phone's first screen (scripts/check-main-bundle.ts;
// docs/design/orca-chat-port-plan.md D3). The first idle moment loads it; before that the placeholder holds its shape.
const editBody = idleChunk(
	() => import("./renderers/EditRenderer").then(module => module.EditRenderer),
	(props: ToolRendererProps) => <FileChangePlaceholder {...props} />,
);
const replacementBody = idleChunk(
	() => import("./renderers/EditRenderer").then(module => module.ReplacementRenderer),
	(props: ToolRendererProps) => <FileChangePlaceholder {...props} />,
);
const writeBody = idleChunk(
	() => import("./renderers/WriteRenderer").then(module => module.WriteRenderer),
	(props: ToolRendererProps) => <WritePlaceholder {...props} />,
);
const EditRenderer = editBody.Component;
const WriteRenderer = writeBody.Component;

/** Loads the file-change renderers; also run in the first idle moment after start. */
export function preloadFileChangeRenderers(): Promise<unknown> {
	return Promise.all([editBody.preload(), replacementBody.preload(), writeBody.preload()]);
}

function lazyRenderer(
	load: () => Promise<ComponentType<ToolRendererProps>>,
	fallback: ReactNode = null,
): ComponentType<ToolRendererProps> {
	const Lazy = lazyChunk(() => load().then(Component => ({ default: Component })));
	return (props: ToolRendererProps) => (
		<Suspense fallback={fallback}>
			<Lazy {...props} />
		</Suspense>
	);
}

// One request for file search results, including the match list shared by grep and ast_grep.
type SearchView = keyof typeof import("./renderers/SearchRenderers");

function searchRenderer(view: SearchView) {
	return idleRenderer<ToolRendererProps>(
		() => import("./renderers/SearchRenderers").then(m => m[view]),
		props => <SearchPlaceholder {...props} view={view} />,
	);
}

/** Reserve visible rows in the same font, padding and height tier as the result list. */
function SearchPlaceholder(props: ToolRendererProps & { view: SearchView }) {
	const result = effectiveResult(props);
	const details = resultDetails(result);
	const glob = props.view === "GlobRenderer";
	const ast = props.view === "AstGrepRenderer";
	const find = props.view === "FindRenderer";
	const hits = find && Array.isArray(details?.hits) && !props.isPartial && !props.isError ? details.hits : null;
	const textOnly = find && !hits;
	let rows = 0;
	let padding = 0;
	if (glob && Array.isArray(details?.files)) {
		rows = Math.min(details.files.length, GLOB_PREVIEW_PATHS);
	} else if (hits) {
		for (const hit of hits) {
			const file = asRecord(hit);
			rows += 1 + asArray(file?.ranges).length;
			if (!props.livePreview && Number.isFinite(file?.linesSeen)) rows++;
			padding += 2; // py-1 on each ranked file
			if (rows >= GREP_PREVIEW_MATCHES) break;
		}
		rows = Math.min(rows, GREP_PREVIEW_MATCHES);
	} else {
		const text = asString(details?.displayContent) || resultText(result);
		for (const line of text.split("\n", glob ? GLOB_PREVIEW_PATHS : GREP_PREVIEW_MATCHES)) {
			if (!line.trim()) continue;
			if (!glob && !find && line.startsWith("#")) padding++; // pt-1 on each grep file header
			rows++;
		}
	}
	return (
		<div
			aria-hidden
			className={cx(
				"flex flex-col",
				ast || find ? "gap-1.5" : "gap-1",
				props.livePreview && !ast && "omp-tool-results",
			)}
			data-tool-body-placeholder=""
		>
			{(!props.livePreview || ast) && (
				<RendererHeader>
					<Skeleton className="h-[1lh] w-1/3" />
				</RendererHeader>
			)}
			{ast && details && !props.isPartial && !props.isError && <Skeleton className="h-5 w-1/2" />}
			{hits && !props.livePreview && (
				<div className="text-omp-xs">
					{(asRecord(details?.stats)?.filesRead != null || details?.threshold != null) && (
						<Skeleton className="h-[1lh] w-1/2" />
					)}
				</div>
			)}
			{rows > 0 ? (
				<ToolSurface
					className={cx(!find && "leading-[1.5]", textOnly ? PREVIEW_SCROLL_SM : PREVIEW_HEIGHT_MD)}
					style={{ overflow: "hidden" }}
				>
					<Skeleton style={{ height: `calc(${rows}lh + ${padding} * var(--spacing))` }} />
				</ToolSurface>
			) : (
				(!glob || props.livePreview) && <Skeleton className="h-[1lh] w-1/3 text-omp-sm" />
			)}
		</div>
	);
}

const loadVibe = () => import("./renderers/VibeRenderer");
const VibeSpawnRenderer = idleRenderer(() => loadVibe().then(m => m.VibeSpawnRenderer));
const VibeSendRenderer = idleRenderer(() => loadVibe().then(m => m.VibeSendRenderer));
const VibeWaitRenderer = idleRenderer(() => loadVibe().then(m => m.VibeWaitRenderer));
const VibeKillRenderer = idleRenderer(() => loadVibe().then(m => m.VibeKillRenderer));
const VibeListRenderer = idleRenderer(() => loadVibe().then(m => m.VibeListRenderer));
const HubRenderer = idleRenderer(() => import("./renderers/HubRenderer").then(m => m.HubRenderer));
const WaitRenderer = idleRenderer(() => import("./renderers/CoordinationRenderer").then(m => m.WaitRenderer));
const LspRenderer = idleRenderer(() => import("./renderers/LspRenderer").then(m => m.LspRenderer));
const DebugRenderer = idleRenderer(() => import("./renderers/DebugRenderer").then(m => m.DebugRenderer));

// Own chunks so the paired phone's first screen stays inside its JS budget (scripts/check-main-bundle.ts).
const TaskRenderer = lazyRenderer(
	() => import("./renderers/TaskRenderer").then(m => m.TaskRenderer),
	<Skeleton className="h-12 w-full" />,
);
const AgentDesktopRenderer = lazyRenderer(() =>
	import("./renderers/AgentDesktopRenderer").then(m => m.AgentDesktopRenderer),
);
const ScheduleRenderer = lazyRenderer(() => import("./renderers/ScheduleRenderer").then(m => m.ScheduleRenderer));
const BotRenderer = lazyRenderer(() => import("./renderers/BotRenderer").then(m => m.BotRenderer));
const GithubRenderer = lazyRenderer(() => import("./renderers/GithubRenderer").then(m => m.GithubRenderer));

/**
 * Tool name → renderer. Every name the sidecar can emit for a top-level call
 * belongs here or in `GENERIC_TOOL_NAMES` below; `xd://` device names resolve
 * through this table too (see `WriteRendererOrDevice`). Anything unmapped falls
 * back to GenericRenderer, which is a lossy view, not a broken one.
 */
export const REGISTRY: Record<string, ComponentType<ToolRendererProps>> = {
	read: ReadRenderer,
	edit: EditRenderer,
	ast_edit: AstEditRenderer,
	apply_patch: EditRenderer,
	goal: GoalRenderer,
	write: WriteRendererOrDevice,
	bash: BashWithCommands,
	grep: searchRenderer("GrepRenderer"),
	find: searchRenderer("FindRenderer"),
	glob: searchRenderer("GlobRenderer"),
	task: TaskRenderer,
	todo: TodoRenderer,
	todowrite: TodoRenderer,
	todo_write: TodoRenderer,
	set_todos: TodoRenderer,
	eval: EvalRenderer,
	browser: BrowserRenderer,
	debug: DebugRenderer,
	lsp: LspRenderer,
	github: GithubRenderer,
	gh: GithubRenderer,
	hub: HubRenderer,
	wait: WaitRenderer,
	ask: AskRenderer,
	computer: ComputerRenderer,
	generate_image: ImageRenderer,
	ast_grep: searchRenderer("AstGrepRenderer"),
	web_search: WebSearchRenderer,
	vibe_spawn: VibeSpawnRenderer,
	vibe_send: VibeSendRenderer,
	vibe_wait: VibeWaitRenderer,
	vibe_kill: VibeKillRenderer,
	vibe_list: VibeListRenderer,
	retain: MemoryRenderer,
	recall: (props: ToolRendererProps) => <MemoryRenderer {...props} operation="recall" />,
	reflect: (props: ToolRendererProps) => <MemoryRenderer {...props} operation="reflect" />,
	memory_edit: MemoryRenderer,
	resolve: ResolveRenderer,
	// A pending reject carries only a reason — the wrapper pins the operation
	// so the card never renders as "Resolving".
	reject: (props: ToolRendererProps) => <ResolveRenderer {...props} operation="reject" />,
	think: ThinkRenderer,
	yield: YieldRenderer,
	[A2UI_TOOL]: A2uiChatCard,
	[AGENT_CONTROL_TOOLS.schedule]: ScheduleRenderer,
	[AGENT_CONTROL_TOOLS.bot]: BotRenderer,
	...NOTE_DEVICES,
};

/** The text a file change's body draws: its diff (one file's or every file's), else the written content. */
function fileChangeText({ args, result, partialResult }: ToolRendererProps): string {
	const details = resultDetails(result) ?? resultDetails(partialResult);
	if (typeof details?.diff === "string" && details.diff) return details.diff;
	const perFile = Array.isArray(details?.perFileResults)
		? (details.perFileResults as unknown[])
				.map(entry => (entry && typeof entry === "object" && "diff" in entry ? String(entry.diff ?? "") : ""))
				.filter(Boolean)
				.join("\n")
		: "";
	if (perFile) return perFile;
	return typeof args.content === "string" ? args.content : "";
}

/**
 * What a file change's body holds while its chunk loads: the same text in the same font, size, wrapping and height cap
 * as the chat diff draws it, painted as a skeleton, so the rows under it do not move when the diff arrives
 * (.omp-rules no-loading-screens: a placeholder keeps the content's shape).
 */
export function FileChangePlaceholder(props: ToolRendererProps) {
	const text = fileChangeText(props);
	return (
		<div aria-hidden className="flex flex-col gap-2" data-file-change-placeholder="">
			<span className="h-5" />
			{text ? (
				<div className="omp-skeleton max-h-72 overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line)">
					<pre className="py-1 ps-[calc(5ch+0.75rem)] pe-2 font-mono text-sc-xs leading-(--sc-leading-normal) whitespace-pre-wrap break-words text-transparent [overflow-wrap:anywhere]">
						{text}
					</pre>
				</div>
			) : (
				<Skeleton className="h-16 w-full" />
			)}
		</div>
	);
}

/**
 * A write's body while its chunk loads: a finished write starts with its content folded (WriteRenderer), so only its
 * line stands in; a live write draws its content at once and keeps the content's shape.
 */
export function WritePlaceholder(props: ToolRendererProps) {
	if (props.livePreview) return <FileChangePlaceholder {...props} />;
	return (
		// The line's own font and size, so it is as tall as the line it stands for.
		<div aria-hidden className="flex flex-col gap-1.5" data-file-change-placeholder="">
			<div className="flex items-center font-mono text-omp-sm">{"\u00a0"}</div>
		</div>
	);
}

// Its own chunk too: the A2UI engine (web_core, zod) and its views load with the first card that needs them. One loader
// for both places it draws, since what this file adds runs on the phone's first screen.
const a2uiChunk = () => import("./renderers/A2uiRenderer");
const LazyA2uiCard = lazyChunk(() => a2uiChunk().then(module => ({ default: module.A2uiCard })));
const LazyA2uiWaiting = lazyChunk(() => a2uiChunk().then(module => ({ default: module.A2uiWaiting })));

/**
 * A `momo_ui` call's card: `live`, its own row in the chat under the work card (the one that may answer); otherwise the
 * step's folded body, drawn inert. While the chunk loads, a block in the card's place, never a spinner.
 */
export function A2uiChatCard({ toolCallId, live }: { toolCallId?: string; live?: boolean }) {
	return toolCallId ? (
		<Suspense fallback={<Skeleton className="h-24 w-full" />}>
			<LazyA2uiCard live={live} toolCallId={toolCallId} />
		</Suspense>
	) : null;
}

/** The dock's row while a `momo_ui` call waits for the person (ExtensionDialog); its chunk is the card's. */
export function A2uiWaitingRow(props: { callId: string; onSkip: () => void; remaining: number | null }) {
	return (
		<Suspense fallback={null}>
			<LazyA2uiWaiting {...props} />
		</Suspense>
	);
}

export function getToolRenderer(name: string, args?: Record<string, unknown>): ComponentType<ToolRendererProps> {
	if (Object.hasOwn(REGISTRY, name)) return REGISTRY[name];
	if (args && replacementEdit(args, name)) return replacementBody.Component;
	if (a2uiToolArgs(name, args)) return A2uiChatCard;
	if (isAgentDesktopTool(name)) return AgentDesktopRenderer;
	return name.startsWith(MCP_TOOL_NAME_PREFIX) ? McpRenderer : GenericRenderer;
}

/** Keys tried in order for a device call's header: the verb, then its object. */
const DEVICE_VERB_KEYS = ["action", "op", "command"] as const;
const DEVICE_OBJECT_KEYS = ["query", "symbol", "path", "file", "pattern", "url", "name"] as const;

function argLine(args: Record<string, unknown>, keys: readonly string[]): string {
	for (const key of keys) {
		const value = args[key];
		if (typeof value === "string" && value.length > 0) return sanitizeToolText(value.split("\n", 1)[0] ?? "");
	}
	return "";
}

function argPair(args: Record<string, unknown>, first: readonly string[], second: readonly string[]): string {
	return [argLine(args, first), argLine(args, second)].filter(Boolean).join(" ");
}

/**
 * `LSP · references foo` instead of `xd://lsp`, so a collapsed device call
 * reads as the tool that ran (parity with the TUI's activity summary).
 */
function xdevSummary(device: string, content: unknown): string {
	const args = decodeXdevPayload(content);
	if (isAgentDesktopTool(device)) return agentDesktopSummary(args);
	const detail = argPair(args, DEVICE_VERB_KEYS, DEVICE_OBJECT_KEYS);
	return detail ? `${device} · ${detail}` : device;
}

/** Batch tools name their payload `items`; the first entry is the header. */
function firstItemContent(args: Record<string, unknown>): string {
	if (!Array.isArray(args.items)) return "";
	const first = args.items[0];
	if (first != null && typeof first === "object")
		return argLine(first as Record<string, unknown>, ["content", "text"]);
	return typeof first === "string" ? first : "";
}

/**
 * One-line header for a collapsed card, computed from call arguments only —
 * the result may not exist yet. Lives next to the renderer table because the
 * header and the body describe the same call; a `switch` in the transcript
 * layer is what let `find`, `checkpoint` and every device call show nothing.
 */
const SUMMARIES: Record<string, (args: Record<string, unknown>) => string> = {
	read: args => argLine(args, ["path", "file"]),
	write: args => {
		const device = xdevWriteTarget(args);
		return device ? xdevSummary(device, args.content) : argLine(args, ["path", "file"]);
	},
	edit: editArgumentSummary,
	apply_patch: editArgumentSummary,
	bash: args => argLine(args, ["command", "cmd"]),
	grep: args => argLine(args, ["pattern"]),
	find: args => argLine(args, ["query"]),
	glob: args => argLine(args, ["path", "pattern"]),
	ast_grep: args => argLine(args, ["pat", "pattern", "query"]),
	ast_edit: args => argLine(args, ["pat", "pattern"]),
	lsp: args => argPair(args, ["action"], ["symbol", "file", "path"]),
	task: args => argLine(args, ["i", "name", "description"]),
	todo: args => argPair(args, ["op"], ["task", "reason"]),
	eval: args => argLine(args, ["title", "language"]),
	debug: args => argPair(args, ["action"], ["program", "file", "symbol"]),
	github: args => argLine(args, ["action", "repo", "url"]),
	hub: args => argPair(args, ["op"], ["agent"]),
	// Stock's wait takes no arguments: the model's intent, else what every wait is for, in the UI
	// language (a fixed English phrase read "대기 background activity" in a Korean card).
	wait: args => argLine(args, ["i"]) || translate("tools.wait.target"),
	ask: args => argLine(args, ["question", "i"]),
	goal: args => argLine(args, ["objective", "op"]),
	checkpoint: args => argLine(args, ["goal"]),
	rewind: args => argLine(args, ["report"]),
	security_scan: args => argLine(args, ["action", "target_kind"]),
	context_notes: args => argLine(args, ["text"]),
	learn: args => argLine(args, ["memory"]),
	manage_skill: args => argPair(args, ["action"], ["name"]),
	memory_edit: args => argPair(args, ["op"], ["id"]),
	retain: args => firstItemContent(args) || argLine(args, ["text", "memory"]),
	recall: args => argLine(args, ["query", "text"]),
	reflect: args => argLine(args, ["topic", "query"]),
	web_search: args => argLine(args, ["query", "i"]),
	generate_image: args => argLine(args, ["subject", "prompt"]),
	tts: args => argLine(args, ["text"]),
	resolve: args => argLine(args, ["reason", "label"]),
	propose: args => argLine(args, ["title"]),
	report_issue: args => argLine(args, ["report"]),
	reject: args => argLine(args, ["reason"]),
};

const FALLBACK_ARG_KEYS = [
	"path",
	"file",
	"file_path",
	"filePath",
	"name",
	"pattern",
	"query",
	"command",
	"action",
	"i",
	"text",
] as const;

/** Header text for any tool call; unknown tools fall back to their first scalar argument. */
export function getToolSummary(name: string, args: Record<string, unknown>): string {
	if (isAgentDesktopTool(name)) return clipCardText(agentDesktopSummary(args));
	const summary = SUMMARIES[name];
	return clipCardText(summary ? summary(args) : argLine(args, FALLBACK_ARG_KEYS));
}

/** What a step did, for the work group's "Read 2 files · Ran 1 command" summary. */
export type ToolActivity = "read" | "edit" | "run" | "search" | "other";

interface ToolMeta {
	/** `tools.label.<label>` i18n suffix; defaults to the tool key when omitted. */
	label?: string;
	icon: LucideIcon;
	activity: ToolActivity;
}

const meta = (icon: LucideIcon, activity: ToolActivity = "other", label?: string): ToolMeta => ({
	icon,
	activity,
	label,
});
const MEMORY = meta(BookMarked);
const TODO = meta(ListTodo, "other", "todo");
const GITHUB = meta(GitPullRequest, "other", "github");
const VIBE = meta(Sparkles, "other", "vibe");

/** Human label + kind icon per tool name; unknown tools keep their raw name and a wrench. */
const TOOL_META: Record<string, ToolMeta> = {
	read: meta(FileText, "read"),
	[A2UI_TOOL]: meta(AppWindow, "other", "a2ui"),
	write: meta(FilePlus2, "edit"),
	edit: meta(Pencil, "edit"),
	apply_patch: meta(Pencil, "edit"),
	ast_edit: meta(FileCode2, "edit"),
	bash: meta(Terminal, "run"),
	eval: meta(Code2, "run"),
	grep: meta(Search, "search"),
	find: meta(FileSearch, "search"),
	glob: meta(FolderSearch, "search"),
	ast_grep: meta(SearchCode, "search"),
	web_search: meta(Globe, "search"),
	lsp: meta(Braces),
	task: meta(Bot),
	todo: TODO,
	todowrite: TODO,
	todo_write: TODO,
	set_todos: TODO,
	browser: meta(AppWindow),
	computer: meta(MousePointer2),
	github: GITHUB,
	gh: GITHUB,
	debug: meta(Bug),
	ask: meta(MessageCircleQuestion),
	wait: meta(Hourglass),
	goal: meta(Target),
	hub: meta(Network),
	retain: MEMORY,
	recall: MEMORY,
	reflect: MEMORY,
	memory_edit: MEMORY,
	learn: MEMORY,
	context_notes: meta(StickyNote),
	manage_skill: meta(Wrench),
	generate_image: meta(ImagePlus),
	tts: meta(Volume2),
	resolve: meta(CheckCheck),
	reject: meta(Ban),
	checkpoint: meta(Flag),
	rewind: meta(History),
	security_scan: meta(ShieldCheck),
	vibe_spawn: VIBE,
	vibe_send: VIBE,
	vibe_wait: VIBE,
	vibe_kill: VIBE,
	vibe_list: VIBE,
	think: meta(Brain),
	yield: meta(Send),
	propose: meta(ClipboardList),
	report_issue: meta(MessageSquareWarning),
};

/** Stock eval's language tokens (`py`, `js` and their long forms) as people name them. */
const EVAL_LANGUAGES: Record<string, string> = {
	py: "Python",
	python: "Python",
	js: "JavaScript",
	javascript: "JavaScript",
};

export interface ToolHeader {
	/** Tool the row is labelled as — the device for an `xd://` call routed through write. */
	tool: string;
	/** Label key (`tools.label.*`, or a parameterized one with `labelParams`), or null for an unknown tool (show `tool` itself). */
	labelKey: string | null;
	labelParams?: Record<string, string>;
	icon: LucideIcon;
	activity: ToolActivity;
	/** Learning steps name their action even when the agent supplied an intent. */
	learning?: boolean;
	/** Visible target text (command, pattern, query…); for file tools, the full path. */
	target: string;
	/** Set when the target is a file path: the row shows the file name first, its folder muted. */
	path?: string;
	/** Further files of a multi-file edit. */
	moreFiles?: number;
}

const FILE_TARGET_TOOLS: Record<string, true> = { read: true, write: true, edit: true, apply_patch: true };

/**
 * Everything the collapsed row needs to read as a human step: label key, kind
 * icon, and the target — a file (name-first), a command, a pattern. Device
 * calls (`write xd://lsp`) read as the device that ran.
 */
export function getToolHeader(name: string, args: Record<string, unknown>, cwd = ""): ToolHeader {
	const device = name === "write" ? xdevWriteTarget(args) : undefined;
	const tool = device || name;
	const info = TOOL_META[tool] ?? (a2uiToolArgs(tool, args) ? TOOL_META[A2UI_TOOL] : undefined);
	const header: ToolHeader = {
		tool,
		labelKey: info ? `tools.label.${info.label ?? tool}` : null,
		icon: info?.icon ?? Wrench,
		activity: info?.activity ?? "other",
		target: "",
	};
	const learning = learningActivity(name, args);
	if (learning) {
		return {
			...header,
			learning: true,
			labelKey: learning.labelKey,
			icon: learning.kind === "skill" ? BookOpen : Brain,
			target: clipCardText(learning.target ?? ""),
		};
	}
	// `mcp__server_tool` (direct or as an `xd://` device) reads as "server · tool" with a plug.
	const desktop = !info && isAgentDesktopTool(tool);
	const mcp = info || desktop ? null : parseMcpToolName(tool);
	if (mcp) {
		header.labelKey = "tools.label.mcpTool";
		header.labelParams = mcp;
		header.icon = Plug;
	}
	// agent-desktop's tools read as "Desktop · snapshot" with the computer-use pointer, like the built-in `computer`.
	if (desktop) {
		header.labelKey = "tools.label.agentDesktop";
		header.labelParams = { command: agentDesktopCommand(tool) };
		header.icon = MousePointer2;
	}
	if (device) {
		const payload = decodeXdevPayload(args.content);
		// A prose device (propose, report_issue) heads with its first line, as stock's device call preview does.
		const prose = NOTE_DEVICES[device] && Object.keys(payload).length === 0 ? argLine(args, ["content"]) : "";
		header.target = clipCardText(
			desktop ? agentDesktopSummary(payload) : prose || argPair(payload, DEVICE_VERB_KEYS, DEVICE_OBJECT_KEYS),
		);
		return header;
	}
	const edit = replacementEdit(args, name);
	if (edit) {
		const path = projectPath(edit.path, cwd);
		return {
			...header,
			icon: Pencil,
			labelKey: "tools.label.edit",
			activity: "edit",
			path,
			target: clipCardText(path),
		};
	}
	const titledPath = acpFileTitlePath(name, cwd);
	if (titledPath) return { ...header, tool: "File", path: titledPath, target: clipCardText(titledPath) };
	if (FILE_TARGET_TOOLS[name]) {
		const paths = name === "edit" || name === "apply_patch" ? editArgumentPaths(args) : [];
		const path = paths[0] ?? argLine(args, ["path", "file", "file_path"]);
		if (path && !hasUriScheme(path)) {
			// The path stays whole: the row clips it on screen and keeps all of it in its tooltip, and the files a
			// turn changed or showed open by it. Only the plain-text target is cut to the card's length.
			header.path = cwd ? projectPath(path, cwd) : path;
			header.target = clipCardText(header.path);
			if (paths.length > 1) header.moreFiles = paths.length - 1;
			return header;
		}
	}
	if (name === "eval") {
		// A code cell is named by the language it runs ("Run JavaScript"), never the wire token
		// ("Run code js"); its target is its title alone.
		// A multi-cell call names its first cell.
		const first = Array.isArray(args.cells) ? args.cells[0] : undefined;
		const cell = first != null && typeof first === "object" ? (first as Record<string, unknown>) : args;
		const language = typeof cell.language === "string" ? cell.language : "js";
		header.labelKey = "chat.work.runLanguage";
		header.labelParams = { language: EVAL_LANGUAGES[language] ?? language };
		header.target = clipCardText(argLine(cell, ["title"]));
		return header;
	}
	header.target = getToolSummary(name, args);
	return header;
}

/**
 * What a call did and how many files it touched, for the work group summary
 * ("Read 2 files · Edited 1 file"). Cheap enough for a store selector: no
 * summary strings are built.
 */
export function getToolActivity(
	name: string,
	args: Record<string, unknown>,
): { activity: ToolActivity; files: number } {
	const device = name === "write" ? xdevWriteTarget(args) : undefined;
	if (replacementEdit(args, name)) return { activity: "edit", files: 1 };
	const activity = TOOL_META[device || name]?.activity ?? "other";
	if (device || activity !== "edit") return { activity, files: 1 };
	return { activity, files: Math.max(1, editArgumentPaths(args).length) };
}
