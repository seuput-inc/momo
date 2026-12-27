import { type ComponentType, type ReactNode, Suspense } from "react";
import { A2UI_TOOL, a2uiToolArgs } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { AGENT_CONTROL_TOOLS } from "../../../shared/agent-control";
import { isAgentDesktopTool } from "../../lib/agent-desktop-name";
import { idleChunk, lazyChunk } from "../../lib/chunk-load";
import { cx, resultDetails, resultText } from "../../lib/format";
import { translate } from "../../lib/i18n";
import { GLOB_PREVIEW_PATHS, GREP_PREVIEW_MATCHES, PREVIEW_HEIGHT_MD, PREVIEW_SCROLL_SM } from "../../lib/preview";
import { decodeXdevPayload, xdevDispatch, xdevInnerResult, xdevWriteTarget } from "../../lib/xdev";
import { Skeleton } from "../common";
import { A2uiChatCard } from "./A2uiCard";
import { replacementEdit } from "./edit-args";
import { BashRenderer } from "./renderers/BashRenderer";
import { GenericRenderer } from "./renderers/GenericRenderer";
import { MCP_TOOL_NAME_PREFIX, McpRenderer } from "./renderers/McpRenderer";
import { ReadRenderer } from "./renderers/ReadRenderer";
import type * as SearchRenderers from "./renderers/SearchRenderers";
import { ThinkRenderer } from "./renderers/ThinkRenderer";
import { ToolSurface } from "./renderers/ToolTextPreview";
import {
	asArray,
	asRecord,
	asString,
	effectiveResult,
	idleRenderer,
	ToolHeader as RendererHeader,
} from "./renderers/tool-frame";
import type { ToolRendererProps } from "./ToolCard";
import { clipCardText, NOTE_DEVICES } from "./tool-header";

const isNoteDevice = (name: string): name is keyof typeof NOTE_DEVICES => Object.hasOwn(NOTE_DEVICES, name);

// The bodies few first screens show open, as one chunk. A row reads the same without it: its header lives in tool-header.ts.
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

const noteRenderers: Record<keyof typeof NOTE_DEVICES, ComponentType<ToolRendererProps>> = {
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
		if (isNoteDevice(device)) {
			const NoteRenderer = noteRenderers[device];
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
					command.inner != null || resolution || isNoteDevice(command.tool)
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
type SearchView = keyof typeof SearchRenderers;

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
	...noteRenderers,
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

export function getToolRenderer(name: string, args?: Record<string, unknown>): ComponentType<ToolRendererProps> {
	if (Object.hasOwn(REGISTRY, name)) return REGISTRY[name];
	if (args && replacementEdit(args, name)) return replacementBody.Component;
	if (a2uiToolArgs(name, args)) return A2uiChatCard;
	if (isAgentDesktopTool(name)) return AgentDesktopRenderer;
	return name.startsWith(MCP_TOOL_NAME_PREFIX) ? McpRenderer : GenericRenderer;
}
