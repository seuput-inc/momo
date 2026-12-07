import { FilePlus2, Settings2 } from "lucide-react";
import { useState } from "react";
import { DiffView } from "../../../lib/diff";
import { basename, cx, headLines, languageFromPath, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { PREVIEW_SCROLL_LG, PREVIEW_TEXT_CHARS } from "../../../lib/preview";
import { CodeBlock } from "../../chat/CodeBlock";
import { MermaidBlock } from "../../chat/MermaidBlock";
import { SvgBlock } from "../../chat/SvgBlock";
import { DisclosureButton } from "../../common";
import { unifiedDiffStats } from "../diff-stats";
import { BodyPathLink, DiffStatChip, type ToolRendererProps } from "../ToolCard";
import { ProtocolWriteRenderer } from "./CoordinationRenderer";
import { DiagnosticsChip, DiagnosticsSection, resultDiagnostics } from "./Diagnostics";
import { liveDiffProps } from "./live-diff";
import {
	asBoolean,
	asNonEmptyString,
	asRecord,
	asString,
	effectiveResultFallback,
	firstNonEmpty,
	parseCfgUrl,
	ToolHeader,
} from "./tool-frame";

/** Written files drawn as a figure, as stock omp draws their fence in a reply. */
function writeFigure(path: string): "svg" | "mermaid" | null {
	if (/\.svg$/i.test(path)) return "svg";
	if (/\.(?:mmd|mermaid)$/i.test(path)) return "mermaid";
	return null;
}

/**
 * `write cfg://path[/save]` (stock pi-coding-agent `ui/tools/write.tsx` cfgView):
 * the setting, its scope (session or saved), the outcome of the user's approval, and `previous → value`.
 */
function CfgWriteView({
	path,
	content,
	result,
	isError,
}: {
	path: string;
	content: string;
	result: unknown;
	isError?: boolean;
}) {
	const t = useT();
	const cfg = asRecord(resultDetails(result)?.cfg);
	const parsed = parseCfgUrl(path, true);
	const settingPath = asString(cfg?.path) ?? parsed?.path ?? "";
	const save = asBoolean(cfg?.save) ?? parsed?.save ?? false;
	const outcome = asString(cfg?.outcome);
	const value = asString(cfg?.value) ?? (content.trim() || "…");
	const previous = asString(cfg?.previous);
	const effective = asString(cfg?.effective);
	return (
		<div className="flex flex-col gap-1" data-tool-cfg-write>
			<ToolHeader>
				<Settings2 className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
				<span className="min-w-0 truncate text-(--sc-text-muted)">{settingPath}</span>
				<span className={cx("shrink-0 text-sc-xs", save ? "text-(--sc-accent)" : "text-(--sc-text-subtle)")}>
					{t(save ? "tools.cfg.persist" : "tools.cfg.session")}
				</span>
				{outcome === "declined" && (
					<span className="shrink-0 text-sc-xs text-(--sc-warning)">{t("tools.cfg.declined")}</span>
				)}
				{outcome === "unchanged" && (
					<span className="shrink-0 text-sc-xs text-(--sc-text-subtle)">{t("tools.cfg.unchanged")}</span>
				)}
			</ToolHeader>
			{isError ? (
				<div className="whitespace-pre-wrap text-sc-sm text-(--sc-danger)">
					{resultText(result).trim() || t("tools.cfg.writeFailed")}
				</div>
			) : (
				<div className="break-words font-mono text-omp-sm">
					{previous !== undefined && <span className="text-(--sc-text-subtle)">{previous} </span>}
					<span className="text-(--sc-text-subtle)">→ </span>
					<span className="text-(--sc-tool-output)">{value}</span>
				</div>
			)}
			{effective !== undefined && (
				<div className="text-sc-xs text-(--sc-warning)">{t("tools.cfg.shadowed", { value: effective })}</div>
			)}
		</div>
	);
}

/**
 * File write: path header + collapsible preview. When the write overwrote an
 * existing file and the sidecar captured the pre-write content, the detail
 * view is the old→new diff (same format the edit tool emits); creates and
 * diff-less overwrites fall back to the written-content preview.
 */
/** Preview ceiling for diff-less write content (lines entered into the DOM). */
const WRITE_PREVIEW_LINES = 500;
export function WriteRenderer(props: ToolRendererProps) {
	const { args, result, isError, isPartial, livePreview, rowShowsTarget } = props;
	const t = useT();
	const [open, setOpen] = useState(livePreview === true);
	const path = firstNonEmpty(args, "path", "file_path") ?? "";
	const content = asString(args.content) ?? "";
	if (/^(?:agent|proc):\/\//i.test(path)) {
		return <ProtocolWriteRenderer {...props} content={content} target={path} />;
	}
	if (/^cfg:\/\//i.test(path)) {
		return <CfgWriteView content={content} isError={isError} path={path} result={result} />;
	}
	const lineCount = content ? content.split("\n").length : 0;
	const { head: previewContent, omitted: previewOmitted } = headLines(content, WRITE_PREVIEW_LINES);
	const liveContent = livePreview
		? content.slice(-PREVIEW_TEXT_CHARS).split("\n").slice(-WRITE_PREVIEW_LINES).join("\n")
		: previewContent;

	const details = resultDetails(effectiveResultFallback(props));
	const diff = asNonEmptyString(details?.diff) ?? null;
	const overwritten = details?.overwritten === true;
	const openPath = asString(details?.resolvedPath) ?? path;
	const stats = diff ? unifiedDiffStats(diff) : null;
	const diagnostics = isError ? [] : resultDiagnostics(details);
	// Failed writes must surface the reason (permission/conflict), not a
	// success-style preview of the requested content.
	const errorText = isError ? headLines(resultText(result), WRITE_PREVIEW_LINES) : null;

	const figure = writeFigure(path);
	// `bare`: inside a figure's box the code needs no border of its own.
	const codeView = diff
		? (_bare: boolean) => (
				<DiffView
					{...(livePreview ? liveDiffProps(diff) : { diff })}
					filePath={path}
					className={cx("rounded", PREVIEW_SCROLL_LG)}
					variant="chat"
				/>
			)
		: content
			? (bare: boolean) => (
					<>
						<CodeBlock
							bare={bare}
							surface={bare ? "sidebar" : undefined}
							code={liveContent}
							language={languageFromPath(path)}
							showLanguage={false}
							showCopy={false}
							startLine={livePreview ? Math.max(1, lineCount - liveContent.split("\n").length + 1) : undefined}
							maxHeightClass="max-h-72"
						/>
						{!livePreview && previewOmitted > 0 && (
							<div className="text-omp-xs text-[var(--sc-text-subtle)]">
								{t("tools.read.more", { count: previewOmitted })}
							</div>
						)}
					</>
				)
			: null;
	if (livePreview) {
		if (isError) return <div className="whitespace-pre-wrap text-sc-sm text-(--sc-danger)">{errorText?.head}</div>;
		return (
			// Streaming content follows its tail; a landed diff marks its newest hunk instead.
			<div className="omp-tool-editor omp-tool-write" data-live-focus={diff || !content ? undefined : "end"}>
				{codeView?.(false) || (
					<div className="text-sc-sm text-(--sc-text-muted)">
						{isPartial ? t("tools.edit.applying") : t("tools.read.empty")}
					</div>
				)}
			</div>
		);
	}
	const fileName = basename(path) || path;
	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				{/* Its own box: the disclosure is full width, this one is as wide as its icons. */}
				<span className="flex shrink-0">
					<DisclosureButton
						aria-label={t("tools.write.content")}
						chevronClassName="size-(--sc-icon-sm) text-(--sc-text-subtle)"
						className="gap-1.5 transition-colors hover:text-(--sc-text)"
						onToggle={() => setOpen(v => !v)}
						open={open}
					>
						<FilePlus2 aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
					</DisclosureButton>
				</span>
				<BodyPathLink openPath={openPath} path={path} rowShowsTarget={rowShowsTarget} />
				<span className="ml-auto flex shrink-0 items-center gap-1.5 text-omp-xs text-(--sc-text-subtle)">
					{stats && !rowShowsTarget && <DiffStatChip stats={stats} />}
					{overwritten && !diff && <span className="text-(--sc-warning)">{t("tools.write.overwritten")}</span>}
					{details?.madeExecutable === true && (
						<span className="text-(--sc-success)">{t("tools.write.executable")}</span>
					)}
					{rowShowsTarget ? null : <DiagnosticsChip files={diagnostics} />}
					<span>{t("tools.write.lines", { count: lineCount })}</span>
				</span>
			</ToolHeader>
			{open && isError && errorText?.head && (
				<div className="max-h-72 overflow-y-auto rounded-(--sc-radius-lg) border border-(--sc-danger)/35 bg-(--sc-danger-soft) px-3 py-2 font-mono text-omp-sm break-words whitespace-pre-wrap text-(--sc-danger-on-soft)">
					{errorText.head}
				</div>
			)}
			{!isError &&
				open &&
				codeView &&
				(figure === "svg" ? (
					<SvgBlock code={content} codeView={codeView(true)} fallback={codeView(false)} title={fileName} />
				) : figure === "mermaid" && !isPartial && content.trim() !== "" ? (
					<MermaidBlock code={content} codeView={codeView(true)} title={fileName} />
				) : (
					codeView(false)
				))}
			<DiagnosticsSection files={diagnostics} />
		</div>
	);
}
