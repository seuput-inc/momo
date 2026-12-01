/**
 * An approved plugin editor (`src/shared/plugin-ui.ts`) for one file, in a chunk of its own so the first screen never
 * carries it.
 *
 * The plugin's page runs in an iframe sandboxed to scripts alone (an opaque origin: no access to Momo's document,
 * storage or `window.omp`; no top navigation, popups, forms or modals) under a policy that allows no network, and
 * talks to the host only through `postMessage` in the bounded protocol. The frame is `PLUGIN_FRAME_URL`, served with
 * that policy as its header (an `about:srcdoc` frame would inherit the page's `script-src 'self'` and run nothing);
 * its first load takes the page (`page`), its second is the page written in place, and the host then sends the file's
 * name and text (`init`, again at each `ready`). The frame may send `ready` and, with the `edit` permission, edited
 * text up to the write cap, at most `PLUGIN_FRAME_RATE` messages a second. The frame never writes: the host's Save
 * does, against the modification time it read. A frame that navigates itself away is closed. Its unsaved text lives
 * in the plugin UI store, so when the listing stops approving the editor the file falls back to Momo's own view with
 * nothing lost.
 */
import { Puzzle, Save } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import {
	PLUGIN_FRAME_RATE,
	PLUGIN_FRAME_SANDBOX,
	PLUGIN_FRAME_TAG,
	PLUGIN_FRAME_TEXT_MAX,
	PLUGIN_FRAME_URL,
	PLUGIN_FRAME_VERSION,
	type PluginFrameHostMessage,
	type PluginFrameInit,
	type PluginUiContribution,
	type PluginUiSurface,
	parsePluginFrameMessage,
	pluginFrameDocument,
} from "../../../shared/plugin-ui";
import { inlineFailure } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import {
	pluginDraftKey,
	refreshPluginUi,
	savePluginDraft,
	settlePluginDraft,
	usePluginUiStore,
} from "../../stores/plugin-ui";
import { toastError } from "../../stores/toast";
import { Banner, Button, InlineNotice } from "../common";
import { useReportFileInfo, ViewerLoading } from "../panels/viewers/viewer-chrome";

/** A refusal that means the editor is no longer approved: the listing is read again and the file falls back. */
const REVOKED = new Set(["not_approved", "not_found", "invalid_contribution"]);

type FileState =
	| { status: "loading" }
	| { status: "error"; message: string; cause?: unknown }
	| { status: "ready"; text: string; mtimeMs: number; size: number; editable: boolean };

type SurfaceState = { status: "loading" } | { status: "error"; message: string } | { status: "ready"; page: string };

function themeOf(): "light" | "dark" {
	return document.documentElement.getAttribute("data-theme") === "light" ? "light" : "dark";
}

export default function PluginEditorFrame({
	contribution,
	path,
	tabId,
}: {
	contribution: PluginUiContribution;
	path: string;
	tabId: string | undefined;
}) {
	const t = useT();
	const rpc = useTabRpc();
	const [surface, setSurface] = useState<SurfaceState>({ status: "loading" });
	const [file, setFile] = useState<FileState>({ status: "loading" });
	const [closed, setClosed] = useState(false);
	const [saving, setSaving] = useState(false);
	const [conflict, setConflict] = useState(false);
	const frameRef = useRef<HTMLIFrameElement | null>(null);
	const loads = useRef(0);
	const key = pluginDraftKey(tabId, path);
	const draft = usePluginUiStore(state => state.drafts[key]);
	const canEdit = contribution.permissions.includes("edit") && file.status === "ready" && file.editable;
	const name = path.split(/[\\/]/).pop() ?? path;

	useReportFileInfo(file.status === "ready" ? file.size : null);

	// The surface: read again from the computer, which answers only an approved contribution.
	useEffect(() => {
		let live = true;
		rpc.readPluginUiSurface(contribution.plugin, contribution.id).then(
			res => {
				if (!live) return;
				const data = res.data as PluginUiSurface | undefined;
				if (res.success && data?.kind === "editor" && typeof data.content === "string")
					setSurface({ status: "ready", page: data.content });
				else {
					if (!res.success && REVOKED.has(res.code ?? "")) refreshPluginUi();
					setSurface({ status: "error", message: res.success ? t("pluginUi.editor.failed") : res.error });
				}
			},
			(cause: unknown) => live && setSurface({ status: "error", message: String(cause) }),
		);
		return () => {
			live = false;
		};
	}, [rpc, contribution.plugin, contribution.id, t]);

	// The file's text, with the time it was read at (a save over a newer file is a conflict).
	useEffect(() => {
		let live = true;
		(async () => {
			const stat = await window.omp.fs.stat(path, tabId);
			if (!stat.ok) throw stat;
			const read = await window.omp.fs.read(path, PLUGIN_FRAME_TEXT_MAX, tabId);
			if (!read.ok) throw read;
			if (!live) return;
			if (read.binary)
				setFile({ status: "ready", text: "", mtimeMs: stat.mtimeMs, size: stat.size, editable: false });
			else
				setFile({
					status: "ready",
					text: read.content,
					mtimeMs: stat.mtimeMs,
					size: read.size,
					editable: !read.truncated,
				});
		})().catch((cause: unknown) => {
			if (!live) return;
			const failure = inlineFailure(cause, t("filesPanel.readFailed"));
			setFile({ status: "error", message: failure.message, cause: failure.cause });
		});
		return () => {
			live = false;
		};
	}, [path, tabId, t]);

	const post = useCallback(() => {
		const target = frameRef.current?.contentWindow;
		if (!target || file.status !== "ready") return;
		const message: PluginFrameInit = {
			tag: PLUGIN_FRAME_TAG,
			v: PLUGIN_FRAME_VERSION,
			type: "init",
			name,
			text: usePluginUiStore.getState().drafts[key]?.text ?? file.text,
			readOnly: !canEdit,
			theme: themeOf(),
		};
		// The frame's origin is opaque: "*" is the only target that reaches it, and only this frame's window gets it.
		target.postMessage(message, "*");
	}, [file, name, key, canEdit]);

	// The bridge: only this frame's messages, within the protocol and the rate.
	useEffect(() => {
		let second = 0;
		let count = 0;
		const listener = (event: MessageEvent) => {
			const source = frameRef.current?.contentWindow;
			if (!source || event.source !== source) return;
			const now = Math.floor(event.timeStamp / 1000);
			if (now !== second) {
				second = now;
				count = 0;
			}
			if (++count > PLUGIN_FRAME_RATE) return;
			const message = parsePluginFrameMessage(event.data);
			if (!message) return;
			if (message.type === "ready") post();
			else if (message.type === "edit" && canEdit && file.status === "ready") {
				const store = usePluginUiStore.getState();
				store.setDraft(
					key,
					message.text === file.text
						? null
						: { text: message.text, mtimeMs: file.mtimeMs, title: contribution.title },
				);
			}
		};
		window.addEventListener("message", listener);
		return () => window.removeEventListener("message", listener);
	}, [post, canEdit, file, key, contribution.title]);

	const onLoad = () => {
		// The first load is the frame's own document, which takes the page; the second is the page written in place;
		// any later one is the frame navigating itself away, which is closed.
		loads.current += 1;
		if (loads.current === 1) {
			if (surface.status !== "ready") return;
			const page: PluginFrameHostMessage = {
				tag: PLUGIN_FRAME_TAG,
				v: PLUGIN_FRAME_VERSION,
				type: "page",
				html: pluginFrameDocument(surface.page),
			};
			// The frame's origin is opaque: "*" is the only target that reaches it.
			frameRef.current?.contentWindow?.postMessage(page, "*");
		} else if (loads.current === 2) post();
		else setClosed(true);
	};

	const save = async (force: boolean) => {
		if (!draft || saving) return;
		setSaving(true);
		const result = await savePluginDraft(path, tabId, draft, force);
		setSaving(false);
		if (result.ok) {
			// An edit that came while the write was in flight stays unsaved.
			settlePluginDraft(key, draft, result.mtimeMs);
			setConflict(false);
			setFile(current =>
				current.status === "ready" ? { ...current, text: draft.text, mtimeMs: result.mtimeMs } : current,
			);
		} else if (result.conflict) setConflict(true);
		else toastError({ title: t("fileViewer.saveFailed"), error: result.error });
	};

	const header = (
		<div
			className="flex shrink-0 items-center gap-2 border-b border-(--sc-divider) px-3 py-1.5"
			data-plugin-editor=""
		>
			<Puzzle aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
			<span className="min-w-0 truncate text-sc-xs text-(--sc-text-muted)">
				{t("pluginUi.editor.openedWith", { title: contribution.title, plugin: contribution.plugin })}
			</span>
			<span aria-live="polite" className="ms-auto text-sc-xs text-(--sc-text-muted)" data-editor-status="">
				{canEdit ? (saving ? t("common.saving") : draft ? t("common.unsaved") : t("common.saved")) : null}
			</span>
			{canEdit && (
				<Button
					disabled={!draft || saving}
					icon={<Save />}
					loading={saving}
					onClick={() => void save(false)}
					size="sm"
					variant="primary"
				>
					{t("fileViewer.save")}
				</Button>
			)}
			<Button onClick={() => usePluginUiStore.getState().setBuiltIn(path, true)} size="sm" variant="ghost">
				{t("pluginUi.editor.builtIn")}
			</Button>
		</div>
	);

	let body: ReactNode;
	if (surface.status === "error" || file.status === "error") {
		const failure =
			surface.status === "error"
				? { message: surface.message, cause: undefined }
				: file.status === "error"
					? { message: file.message, cause: file.cause }
					: null;
		body = (
			<div className="p-3">
				<InlineNotice detail={failure?.cause} live title={failure?.message ?? ""} tone="danger" />
			</div>
		);
	} else if (closed) {
		body = (
			<div className="p-3">
				<InlineNotice live title={t("pluginUi.editor.navigated")} tone="danger" />
			</div>
		);
	} else if (surface.status === "loading" || file.status === "loading") {
		body = <ViewerLoading />;
	} else {
		body = (
			<iframe
				allow=""
				className="h-full w-full border-0 bg-(--sc-surface-1)"
				data-plugin-frame=""
				onLoad={onLoad}
				ref={frameRef}
				referrerPolicy="no-referrer"
				sandbox={PLUGIN_FRAME_SANDBOX}
				src={PLUGIN_FRAME_URL}
				title={t("pluginUi.editor.frameTitle", { title: contribution.title })}
			/>
		);
	}

	return (
		<div className="flex h-full min-h-0 flex-col">
			{header}
			{conflict && (
				<div className="shrink-0 px-3 pt-2">
					<Banner
						actions={
							<Button disabled={saving} onClick={() => void save(true)} size="sm">
								{t("fileViewer.overwrite")}
							</Button>
						}
						live
						variant="warning"
					>
						{t("fileViewer.changedOnDisk")}
					</Banner>
				</div>
			)}
			<div className="min-h-0 flex-1">{body}</div>
		</div>
	);
}
