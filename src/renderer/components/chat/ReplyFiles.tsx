/**
 * The files a reply names (chat-media.ts `referencedFiles`), under the reply:
 * players for audio and video, and a FileCard for everything else (a picture,
 * a PDF's first page, a page drawn in a sandbox, a document's first rows or
 * slide; a row for an archive or another file it hands over), each with its
 * preview, its place (Finder/Explorer here, saving it from a paired host or to
 * the phone) and its menu. A picture already shown by a tool, inline or in
 * an A2UI surface during the turn is not drawn twice. Source and text citations
 * stay inline. A missing file (moved, deleted, never written) draws nothing.
 */
import { Suspense, useMemo } from "react";
import { a2uiToolArgs } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import type { AgentMessage } from "../../../shared/rpc-types";
import { useFrameSelector } from "../../hooks/use-frame-selector";
import { extractResultImages, resultDetails } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { messageIdentity } from "../../lib/message-identity";
import { messageText } from "../../lib/messages";
import { transcriptRows } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { type ToolEntry, toolEntryKey } from "../../stores/tools";
import { hasUriScheme } from "../tools/edit-args";
import { getToolHeader, LazyA2uiImages } from "../tools/index";
import { type ChatFileReference, chatFileKey, embeddedImagePaths, fileUrlPath } from "../tools/media/chat-media";
import { FileCard } from "../tools/media/FileCard";
import { ChatMedia } from "../tools/media/ToolMedia";
import { useRunStores } from "./work/use-work-run";

/** Compact rows may be copies containing only the text. The original block still identifies the message. */
function replyTurn(transcript: AgentMessage[], message: AgentMessage): AgentMessage[] {
	const text = Array.isArray(message.content) && message.content.find(block => block.type === "text");
	const identity = messageIdentity(message);
	let index = transcript.findIndex(
		m => m === message || (text && Array.isArray(m.content) && m.content.includes(text)),
	);
	if (index < 0 && identity) index = transcript.findIndex(m => messageIdentity(m) === identity);
	if (index < 0) return [message];
	const startsTurn = (m: AgentMessage) => m.role === "user" && !m.steering;
	let start = index;
	while (start > 0 && !startsTurn(transcript[start - 1]!)) start--;
	let end = index + 1;
	while (end < transcript.length && !startsTurn(transcript[end]!)) end++;
	return transcript.slice(start, end);
}

// Finished entries are immutable. Avoid extracting the same base64 payload on every live message.
const toolImages = new WeakMap<ToolEntry, string | null>();
function toolImagePath(entry: ToolEntry): string | null {
	const cached = toolImages.get(entry);
	if (cached !== undefined) return cached;
	// A paired page receives the bytes behind /blob/<opaque token>. The result still names
	// the source file in mediaPath (or the call's path), just as it does for inline bytes.
	let image: string | null = null;
	if (!entry.isError && extractResultImages(entry.result).some(image => image.src)) {
		const mediaPath = resultDetails(entry.result)?.mediaPath;
		const path = typeof mediaPath === "string" ? mediaPath : getToolHeader(entry.toolName, entry.args).path;
		// A raw tool path can contain literal #, ?, : or % escapes. Only a file URI needs decoding.
		if (path && /^file:\/\//i.test(path)) image = fileUrlPath(path);
		else if (path && !hasUriScheme(path)) image = path;
	}
	toolImages.set(entry, image);
	return image;
}

function ReplyFileList({ references }: { references: readonly ChatFileReference[] }) {
	const t = useT();
	if (references.length === 0) return null;
	return (
		<div className="omp-chat-media-list" aria-label={t("chat.media.referenced")} data-reply-files="" role="group">
			{references.map(({ path, kind }) =>
				kind === "video" || kind === "audio" ? (
					<ChatMedia key={path} kind={kind} path={path} />
				) : (
					<FileCard hideMissing key={path} path={path} />
				),
			)}
		</div>
	);
}

interface ReplyFilesProps {
	references: readonly ChatFileReference[];
	message?: AgentMessage;
}

/** Only replies that name pictures need to follow the rest of their turn. */
function ReplyFilesWithPictures({ references, message }: ReplyFilesProps) {
	const { tools, subagents, messages } = useRunStores();
	const cwd = useSessionStore(state => state.cwd);
	const committed = useFrameSelector(messages, state => state.messages);
	const live = useFrameSelector(messages, state => state.liveMessages);
	const toolsVersion = useFrameSelector(tools, state => state.finishedVersion);
	const surfacesKey = useFrameSelector(subagents, state =>
		[...state.surfaces].map(([id, surface]) => `${id}:${surface.getState().finishedVersion}`).join("|"),
	);
	// biome-ignore lint/correctness/useExhaustiveDependencies: the versions encode every entry map read here.
	const { shown, views } = useMemo(() => {
		const shown = new Set<string>();
		const views: string[] = [];
		const add = (path: string | null) => {
			if (path) shown.add(chatFileKey(path, cwd));
		};
		const calls = new Set<string>();
		const state = tools.getState();
		if (message) {
			for (const row of replyTurn(transcriptRows(committed, live), message)) {
				if (row.role !== "assistant") continue;
				embeddedImagePaths(messageText(row)).forEach(add);
				if (!Array.isArray(row.content)) continue;
				for (const block of row.content) {
					if (block.type !== "toolCall") continue;
					const key = toolEntryKey(block);
					calls.add(key);
					if (a2uiToolArgs(block.name, block.arguments)) views.push(key);
					const entry = state.finishedTools.get(key);
					if (entry) add(toolImagePath(entry));
				}
			}
		} else {
			for (const entry of state.finishedTools.values()) add(toolImagePath(entry));
		}
		const agents = subagents.getState();
		for (const [id, surface] of agents.surfaces) {
			const parent = agents.subagents.get(id)?.parentToolCallId;
			if (message && parent && !calls.has(state.entryKeyForCallId(parent))) continue;
			for (const entry of surface.getState().finishedTools.values()) add(toolImagePath(entry));
		}
		return { shown, views };
	}, [message, committed, live, toolsVersion, surfacesKey, cwd, tools, subagents]);
	const list = (images: readonly string[]) => {
		const seen = new Set(shown);
		for (const path of images) seen.add(chatFileKey(path, cwd));
		const kept = references.filter(({ path, kind }) => {
			if (kind !== "image") return true;
			const key = chatFileKey(path, cwd);
			if (seen.has(key)) return false;
			seen.add(key);
			return true;
		});
		return <ReplyFileList references={kept} />;
	};
	return views.length ? (
		<Suspense fallback={null}>
			<LazyA2uiImages calls={views}>{list}</LazyA2uiImages>
		</Suspense>
	) : (
		list([])
	);
}

export function ReplyFiles(props: ReplyFilesProps) {
	return props.references.some(reference => reference.kind === "image") ? (
		<ReplyFilesWithPictures {...props} />
	) : (
		<ReplyFileList references={props.references} />
	);
}

/** A file a prompt mentions: `inText` when its mention still reads in the prompt's text (a sentence names it). */
export interface PromptFile {
	path: string;
	inText: boolean;
}

/**
 * The files a prompt attached (its `@path` mentions, which omp reads as it sends), under the prompt as cards.
 * One whose line left the text shows even once it is gone ("Deleted"); one a sentence names shows only while
 * it is there (a `@word` that names no file is prose).
 */
export function PromptFiles({ files }: { files: readonly PromptFile[] }) {
	const t = useT();
	if (files.length === 0) return null;
	return (
		<div aria-label={t("chat.promptFiles")} className="omp-prompt-files" data-prompt-files="" role="group">
			{files.map(file => (
				<FileCard hideMissing={file.inText} key={file.path} path={file.path} />
			))}
		</div>
	);
}
