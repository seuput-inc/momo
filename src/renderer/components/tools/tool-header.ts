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
import { A2UI_TOOL, a2uiToolArgs } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { agentDesktopCommand, agentDesktopSummary, isAgentDesktopTool } from "../../lib/agent-desktop-name";
import { sanitizeToolText } from "../../lib/format";
import { translate } from "../../lib/i18n";
import { learningActivity } from "../../lib/learning-activity";
import { decodeXdevPayload, xdevWriteTarget } from "../../lib/xdev";
import {
	acpFileTitlePath,
	editArgumentPaths,
	editArgumentSummary,
	hasUriScheme,
	projectPath,
	replacementEdit,
} from "./edit-args";
import { parseMcpToolName } from "./renderers/McpRenderer";
import { clipText } from "./renderers/tool-frame";

/** Device writes whose payload is prose (a plan, an issue report) rather than JSON arguments. */
export const NOTE_DEVICES = { propose: true, report_issue: true };

/** Clipped by CSS, but a megabyte of pasted text must not enter the DOM. */
const CARD_TEXT_MAX_CHARS = 160;
export const clipCardText = (text: string) => clipText(text, CARD_TEXT_MAX_CHARS);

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
		const prose =
			Object.hasOwn(NOTE_DEVICES, device) && Object.keys(payload).length === 0 ? argLine(args, ["content"]) : "";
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
