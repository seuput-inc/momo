import {
	AppWindow,
	Ban,
	BookMarked,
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
import { type ComponentType, Suspense } from "react";
import { A2UI_MCP_TOOL, isA2uiToolName } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { AGENT_CONTROL_TOOLS } from "../../../shared/agent-control";
import { agentDesktopCommand, agentDesktopSummary, isAgentDesktopTool } from "../../lib/agent-desktop-name";
import { idleChunk, lazyChunk } from "../../lib/chunk-load";
import { resultDetails, sanitizeToolText } from "../../lib/format";
import { translate } from "../../lib/i18n";
import { decodeXdevPayload, xdevDispatch, xdevInnerResult, xdevWriteTarget } from "../../lib/xdev";
import { Skeleton } from "../common";
import { editArgumentPaths, editArgumentSummary } from "./edit-args";
import { AskRenderer } from "./renderers/AskRenderer";
import { AstEditRenderer } from "./renderers/AstEditRenderer";
import { AstGrepRenderer } from "./renderers/AstGrepRenderer";
import { BashRenderer } from "./renderers/BashRenderer";
import { BrowserRenderer } from "./renderers/BrowserRenderer";
import { ComputerRenderer } from "./renderers/ComputerRenderer";
import { WaitRenderer } from "./renderers/CoordinationRenderer";
import { DeviceNoteRenderer } from "./renderers/DeviceNoteRenderer";
import { EvalRenderer } from "./renderers/EvalRenderer";
import { FindRenderer } from "./renderers/FindRenderer";
import { GenericRenderer } from "./renderers/GenericRenderer";
import { GlobRenderer } from "./renderers/GlobRenderer";
import { GoalRenderer } from "./renderers/GoalRenderer";
import { GrepRenderer } from "./renderers/GrepRenderer";
import { ImageRenderer } from "./renderers/ImageRenderer";
import { MCP_TOOL_NAME_PREFIX, McpRenderer, parseMcpToolName } from "./renderers/McpRenderer";
import { MemoryRenderer } from "./renderers/MemoryRenderer";
import { ReadRenderer } from "./renderers/ReadRenderer";
import { ResolveRenderer } from "./renderers/ResolveRenderer";
import { ThinkRenderer } from "./renderers/ThinkRenderer";
import { TodoRenderer } from "./renderers/TodoRenderer";
import { WebSearchRenderer } from "./renderers/WebSearchRenderer";
import { YieldRenderer } from "./renderers/YieldRenderer";
import type { ToolRendererProps } from "./ToolCard";

export type { ToolRendererProps };

/** Clipped by CSS, but a megabyte of pasted text must not enter the DOM. */
const CARD_TEXT_MAX_CHARS = 160;

function clipCardText(text: string): string {
	return text.length > CARD_TEXT_MAX_CHARS ? `${text.slice(0, CARD_TEXT_MAX_CHARS)}…` : text;
}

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
const writeBody = idleChunk(
	() => import("./renderers/WriteRenderer").then(module => module.WriteRenderer),
	(props: ToolRendererProps) => <WritePlaceholder {...props} />,
);
const EditRenderer = editBody.Component;
const WriteRenderer = writeBody.Component;

/** Loads the file-change renderers; also run in the first idle moment after start. */
export function preloadFileChangeRenderers(): Promise<unknown> {
	return Promise.all([editBody.preload(), writeBody.preload()]);
}

/**
 * Bodies the first screen never draws (a row shows them only once opened): their own chunks, loaded in the first idle
 * moment after start, so the paired phone's first screen stays well inside its budget (scripts/check-main-bundle.ts).
 * A row opened before then holds a body's usual height meanwhile.
 */
function BodyPlaceholder() {
	return <Skeleton className="h-16 w-full" data-tool-body-placeholder="" />;
}
const loadVibe = () => import("./renderers/VibeRenderer");
const VibeSpawnRenderer = idleChunk(() => loadVibe().then(m => m.VibeSpawnRenderer), BodyPlaceholder).Component;
const VibeSendRenderer = idleChunk(() => loadVibe().then(m => m.VibeSendRenderer), BodyPlaceholder).Component;
const VibeWaitRenderer = idleChunk(() => loadVibe().then(m => m.VibeWaitRenderer), BodyPlaceholder).Component;
const VibeKillRenderer = idleChunk(() => loadVibe().then(m => m.VibeKillRenderer), BodyPlaceholder).Component;
const VibeListRenderer = idleChunk(() => loadVibe().then(m => m.VibeListRenderer), BodyPlaceholder).Component;
const HubRenderer = idleChunk(
	() => import("./renderers/HubRenderer").then(m => m.HubRenderer),
	BodyPlaceholder,
).Component;
const LspRenderer = idleChunk(
	() => import("./renderers/LspRenderer").then(m => m.LspRenderer),
	BodyPlaceholder,
).Component;
const DebugRenderer = idleChunk(
	() => import("./renderers/DebugRenderer").then(m => m.DebugRenderer),
	BodyPlaceholder,
).Component;

/**
 * Tool name → renderer. Every name the sidecar can emit for a top-level call
 * belongs here or in `GENERIC_TOOL_NAMES` below; `xd://` device names resolve
 * through this table too (see `WriteRendererOrDevice`). Anything unmapped falls
 * back to GenericRenderer, which is a lossy view, not a broken one.
 */
const REGISTRY: Record<string, ComponentType<ToolRendererProps>> = {
	read: ReadRenderer,
	edit: EditRenderer,
	ast_edit: AstEditRenderer,
	apply_patch: EditRenderer,
	goal: GoalRenderer,
	write: WriteRendererOrDevice,
	bash: BashWithCommands,
	grep: GrepRenderer,
	find: FindRenderer,
	glob: GlobRenderer,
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
	ast_grep: AstGrepRenderer,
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
	a2ui: A2uiChatCard,
	[A2UI_MCP_TOOL]: A2uiChatCard,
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

const LazyTaskRenderer = lazyChunk(() =>
	import("./renderers/TaskRenderer").then(module => ({ default: module.TaskRenderer })),
);

function TaskRenderer(props: ToolRendererProps) {
	return (
		<Suspense fallback={<Skeleton className="h-12 w-full" />}>
			<LazyTaskRenderer {...props} />
		</Suspense>
	);
}

// Its own chunk: the paired phone's first screen stays inside its JavaScript budget (scripts/check-main-bundle.ts).
const LazyAgentDesktopRenderer = lazyChunk(() =>
	import("./renderers/AgentDesktopRenderer").then(module => ({ default: module.AgentDesktopRenderer })),
);

// Its own chunk too: the schedule card's trigger words (shared/schedules, lib/schedule-text) stay off the phone's first
// screen.
const LazyScheduleRenderer = lazyChunk(() =>
	import("./renderers/ScheduleRenderer").then(module => ({ default: module.ScheduleRenderer })),
);

function ScheduleRenderer(props: ToolRendererProps) {
	return (
		<Suspense fallback={null}>
			<LazyScheduleRenderer {...props} />
		</Suspense>
	);
}

// Its own chunk too: a bot's Connect card carries the connectors' setup (bots/BotConnectors), off the phone's first
// screen.
const LazyBotRenderer = lazyChunk(() =>
	import("./renderers/BotRenderer").then(module => ({ default: module.BotRenderer })),
);

function BotRenderer(props: ToolRendererProps) {
	return (
		<Suspense fallback={null}>
			<LazyBotRenderer {...props} />
		</Suspense>
	);
}

function AgentDesktopRenderer(props: ToolRendererProps) {
	return (
		<Suspense fallback={null}>
			<LazyAgentDesktopRenderer {...props} />
		</Suspense>
	);
}

// Its own chunk too: the GitHub card's live PR reads, mentions and link cards (lib/link-peek.ts, the PR Center's store)
// stay off the phone's first screen.
const LazyGithubRenderer = lazyChunk(() =>
	import("./renderers/GithubRenderer").then(module => ({ default: module.GithubRenderer })),
);

function GithubRenderer(props: ToolRendererProps) {
	return (
		<Suspense fallback={null}>
			<LazyGithubRenderer {...props} />
		</Suspense>
	);
}

// Its own chunk too: the A2UI engine (web_core, zod) and its views load with the first card that needs them. One loader
// for both places it draws, since what this file adds runs on the phone's first screen.
const a2uiChunk = () => import("./renderers/A2uiRenderer");
const LazyA2uiCard = lazyChunk(() => a2uiChunk().then(module => ({ default: module.A2uiCard })));
const LazyA2uiWaiting = lazyChunk(() => a2uiChunk().then(module => ({ default: module.A2uiWaiting })));

/**
 * An `a2ui` call's card: `live`, its own row in the chat under the work card (the one that may answer); otherwise the
 * step's folded body, drawn inert. While the chunk loads, a block in the card's place, never a spinner.
 */
export function A2uiChatCard({ toolCallId, live }: { toolCallId?: string; live?: boolean }) {
	return toolCallId ? (
		<Suspense fallback={<Skeleton className="h-24 w-full" />}>
			<LazyA2uiCard live={live} toolCallId={toolCallId} />
		</Suspense>
	) : null;
}

/** The dock's row while an `a2ui` call waits for the person (ExtensionDialog); its chunk is the card's. */
export function A2uiWaitingRow(props: { callId: string; onSkip: () => void; remaining: number | null }) {
	return (
		<Suspense fallback={null}>
			<LazyA2uiWaiting {...props} />
		</Suspense>
	);
}

export function getToolRenderer(name: string): ComponentType<ToolRendererProps> {
	if (Object.hasOwn(REGISTRY, name)) return REGISTRY[name];
	if (isA2uiToolName(name)) return A2uiChatCard;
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

/**
 * `LSP · references foo` instead of `xd://lsp`, so a collapsed device call
 * reads as the tool that ran (parity with the TUI's activity summary).
 */
function xdevSummary(device: string, content: unknown): string {
	const args = decodeXdevPayload(content);
	if (isAgentDesktopTool(device)) return agentDesktopSummary(args);
	const detail = [argLine(args, DEVICE_VERB_KEYS), argLine(args, DEVICE_OBJECT_KEYS)].filter(Boolean).join(" ");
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
	lsp: args => [argLine(args, ["action"]), argLine(args, ["symbol", "file", "path"])].filter(Boolean).join(" "),
	task: args => argLine(args, ["i", "name", "description"]),
	todo: args => [argLine(args, ["op"]), argLine(args, ["task", "reason"])].filter(Boolean).join(" "),
	eval: args => argLine(args, ["title", "language"]),
	debug: args => [argLine(args, ["action"]), argLine(args, ["program", "file", "symbol"])].filter(Boolean).join(" "),
	github: args => argLine(args, ["action", "repo", "url"]),
	hub: args => argLine(args, ["op", "agent"]),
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
	manage_skill: args => [argLine(args, ["action"]), argLine(args, ["name"])].filter(Boolean).join(" "),
	memory_edit: args => [argLine(args, ["op"]), argLine(args, ["id"])].filter(Boolean).join(" "),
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

const FALLBACK_ARG_KEYS = ["path", "file", "name", "pattern", "query", "command", "action", "i", "text"] as const;

/** Header text for any tool call; unknown tools fall back to their first scalar argument. */
export function getToolSummary(name: string, args: Record<string, unknown>): string {
	if (isAgentDesktopTool(name)) return clipCardText(agentDesktopSummary(args));
	const summary = SUMMARIES[name];
	return clipCardText(summary ? summary(args) : argLine(args, FALLBACK_ARG_KEYS));
}

/** What a step did, for the work group's "Read 2 files · Ran 1 command" summary. */
export type ToolActivity = "read" | "edit" | "run" | "search" | "other";

interface ToolMeta {
	/** `tools.label.<label>` i18n suffix; aliases share one label. */
	label: string;
	icon: LucideIcon;
	activity: ToolActivity;
}

const MEMORY: Omit<ToolMeta, "label"> = { icon: BookMarked, activity: "other" };
const TODO: ToolMeta = { label: "todo", icon: ListTodo, activity: "other" };
const GITHUB: ToolMeta = { label: "github", icon: GitPullRequest, activity: "other" };
const VIBE: ToolMeta = { label: "vibe", icon: Sparkles, activity: "other" };

/** Human label + kind icon per tool name; unknown tools keep their raw name and a wrench. */
const TOOL_META: Record<string, ToolMeta> = {
	read: { label: "read", icon: FileText, activity: "read" },
	a2ui: { label: "a2ui", icon: AppWindow, activity: "other" },
	write: { label: "write", icon: FilePlus2, activity: "edit" },
	edit: { label: "edit", icon: Pencil, activity: "edit" },
	apply_patch: { label: "apply_patch", icon: Pencil, activity: "edit" },
	ast_edit: { label: "ast_edit", icon: FileCode2, activity: "edit" },
	bash: { label: "bash", icon: Terminal, activity: "run" },
	eval: { label: "eval", icon: Code2, activity: "run" },
	grep: { label: "grep", icon: Search, activity: "search" },
	find: { label: "find", icon: FileSearch, activity: "search" },
	glob: { label: "glob", icon: FolderSearch, activity: "search" },
	ast_grep: { label: "ast_grep", icon: SearchCode, activity: "search" },
	web_search: { label: "web_search", icon: Globe, activity: "search" },
	lsp: { label: "lsp", icon: Braces, activity: "other" },
	task: { label: "task", icon: Bot, activity: "other" },
	todo: TODO,
	todowrite: TODO,
	todo_write: TODO,
	set_todos: TODO,
	browser: { label: "browser", icon: AppWindow, activity: "other" },
	computer: { label: "computer", icon: MousePointer2, activity: "other" },
	github: GITHUB,
	gh: GITHUB,
	debug: { label: "debug", icon: Bug, activity: "other" },
	ask: { label: "ask", icon: MessageCircleQuestion, activity: "other" },
	wait: { label: "wait", icon: Hourglass, activity: "other" },
	goal: { label: "goal", icon: Target, activity: "other" },
	hub: { label: "hub", icon: Network, activity: "other" },
	retain: { label: "retain", ...MEMORY },
	recall: { label: "recall", ...MEMORY },
	reflect: { label: "reflect", ...MEMORY },
	memory_edit: { label: "memory_edit", ...MEMORY },
	learn: { label: "learn", ...MEMORY },
	context_notes: { label: "context_notes", icon: StickyNote, activity: "other" },
	manage_skill: { label: "manage_skill", icon: Wrench, activity: "other" },
	generate_image: { label: "generate_image", icon: ImagePlus, activity: "other" },
	tts: { label: "tts", icon: Volume2, activity: "other" },
	resolve: { label: "resolve", icon: CheckCheck, activity: "other" },
	reject: { label: "reject", icon: Ban, activity: "other" },
	checkpoint: { label: "checkpoint", icon: Flag, activity: "other" },
	rewind: { label: "rewind", icon: History, activity: "other" },
	security_scan: { label: "security_scan", icon: ShieldCheck, activity: "other" },
	vibe_spawn: VIBE,
	vibe_send: VIBE,
	vibe_wait: VIBE,
	vibe_kill: VIBE,
	vibe_list: VIBE,
	think: { label: "think", icon: Brain, activity: "other" },
	yield: { label: "yield", icon: Send, activity: "other" },
	propose: { label: "propose", icon: ClipboardList, activity: "other" },
	report_issue: { label: "report_issue", icon: MessageSquareWarning, activity: "other" },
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
export function getToolHeader(name: string, args: Record<string, unknown>): ToolHeader {
	const device = name === "write" ? xdevWriteTarget(args) : undefined;
	const tool = device || name;
	const meta = TOOL_META[tool] ?? (isA2uiToolName(tool) ? TOOL_META.a2ui : undefined);
	const header: ToolHeader = {
		tool,
		labelKey: meta ? `tools.label.${meta.label}` : null,
		icon: meta?.icon ?? Wrench,
		activity: meta?.activity ?? "other",
		target: "",
	};
	// `mcp__server_tool` (direct or as an `xd://` device) reads as "server · tool" with a plug.
	const desktop = !meta && isAgentDesktopTool(tool);
	const mcp = meta || desktop ? null : parseMcpToolName(tool);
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
			desktop
				? agentDesktopSummary(payload)
				: prose ||
						[argLine(payload, DEVICE_VERB_KEYS), argLine(payload, DEVICE_OBJECT_KEYS)].filter(Boolean).join(" "),
		);
		return header;
	}
	if (FILE_TARGET_TOOLS[name]) {
		const paths = name === "edit" || name === "apply_patch" ? editArgumentPaths(args) : [];
		const path = paths[0] ?? argLine(args, ["path", "file", "file_path"]);
		if (path && !/^[a-z][a-z0-9+.-]*:\/\//i.test(path)) {
			header.path = clipCardText(path);
			header.target = header.path;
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
	const activity = TOOL_META[device || name]?.activity ?? "other";
	if (device || activity !== "edit") return { activity, files: 1 };
	return { activity, files: Math.max(1, editArgumentPaths(args).length) };
}
