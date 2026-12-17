import { FileText, Globe, Settings2 } from "lucide-react";
import {
	basename,
	extractResultImage,
	headLines,
	languageFromPath,
	resultDetails,
	resultText,
} from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { PREVIEW_HEIGHT_LG, PREVIEW_SCROLL_LG, READ_PREVIEW_LINES } from "../../../lib/preview";
import { CodeBlock } from "../../chat/CodeBlock";
import { hasUriScheme } from "../edit-args";
import { ToolImage } from "../media/ToolImage";
import { BodyPathLink, type ToolRendererProps } from "../ToolCard";
import { metaTruncation, TruncationNote } from "./output-meta";
import {
	asNumber,
	asRecord,
	asString,
	asStringArray,
	effectiveResult,
	idleRenderer,
	parseCfgUrl,
	ToolErrorBox,
	ToolHeader,
	ToolMutedNote,
} from "./tool-frame";

// Ordinary reads show their file link immediately. Only proc:// needs the job views shared with wait and write.
const ProcReadRenderer = idleRenderer(() => import("./CoordinationRenderer").then(m => m.ProcReadRenderer));

/**
 * File read: path header + syntax-highlighted preview. Prefers the sidecar's
 * structured `details.displayContent` (prefix-free text + real start line) so
 * ranged/hashline reads show correct gutter numbers instead of selector
 * prefixes; falls back to the model-facing result text for non-text kinds.
 */
interface ReadToolDetails {
	kind?: "file" | "url";
	resolvedPath?: string;
	/** Stock read's absolute path of the image or video it showed. */
	mediaPath?: string;
	url?: string;
	finalUrl?: string;
	contentType?: string;
	method?: string;
	notes?: unknown;
	truncated?: boolean;
	displayContent?: { text: string; startLine: number; lineNumbers?: Array<number | null> };
	proc?: unknown;
	cfg?: unknown;
	suffixResolution?: { from?: unknown; to?: unknown };
	summary?: { elidedSpans?: unknown };
	conflictCount?: unknown;
}

/** Host of a URL for the "from …" redirect note; the raw text when it does not parse. */
function urlHost(url: string): string {
	try {
		return new URL(url).host || url;
	} catch {
		return url;
	}
}

/** Strip a trailing read selector (`file.ts:50-100`, `db.sqlite:users`) for
 * display and language detection; drive letters (`C:/x`) stay intact. */
function stripReadSelector(path: string): string {
	if (hasUriScheme(path)) return path;
	const index = path.lastIndexOf(":");
	return index > 1 ? path.slice(0, index) : path;
}

export function ReadRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial, livePreview, rowShowsTarget } = props;
	const t = useT();
	const path = asString(args.path) ?? "";
	const effective = effectiveResult(props);
	const details = (resultDetails(effective) ?? {}) as ReadToolDetails;
	if (/^proc:\/\//i.test(path) || details.proc !== undefined) {
		return <ProcReadRenderer {...props} id={path.replace(/^proc:\/\//i, "")} procDetails={details.proc} />;
	}
	const structuredPath = details.resolvedPath ?? details.finalUrl ?? details.url;
	const basePath = typeof structuredPath === "string" && structuredPath ? structuredPath : stripReadSelector(path);
	const display = details.displayContent;
	const image = extractResultImage(effective);
	const rawText = display?.text ?? resultText(effective);
	const { head, omitted } = headLines(rawText, READ_PREVIEW_LINES);
	const cfg = asRecord(details.cfg);
	const cfgPath = cfg ? (asString(cfg.path) ?? "") : (parseCfgUrl(path)?.path ?? null);
	const isUrl = details.kind === "url";
	const suffixFrom = asString(details.suffixResolution?.from);
	const elidedSpans = asNumber(details.summary?.elidedSpans);
	const conflicts = asNumber(details.conflictCount) ?? 0;
	const truncation = metaTruncation(asRecord(details));
	const meta: string[] = [];
	if (cfg) {
		const count = asNumber(cfg.count) ?? 0;
		const modified = asNumber(cfg.modified) ?? 0;
		meta.push(t("tools.cfg.settings", { count }));
		if (modified) meta.push(t("tools.cfg.modified", { count: modified }));
	}
	if (isUrl) {
		if (details.url && details.finalUrl && details.url !== details.finalUrl) {
			meta.push(t("tools.read.redirectedFrom", { host: urlHost(details.url) }));
		}
		if (details.contentType) meta.push(details.contentType);
		if (details.method) meta.push(details.method);
		for (const note of asStringArray(details.notes)) if (note) meta.push(note);
	}
	if (suffixFrom) meta.push(t("tools.read.correctedFrom", { path: suffixFrom }));
	if (elidedSpans !== undefined) meta.push(t("tools.read.summary", { count: elidedSpans }));
	const HeadIcon = cfgPath !== null ? Settings2 : isUrl ? Globe : FileText;
	// Under a row that shows it, a file keeps only an "Open file" link; a URL or internal resource is no file to open.
	const rowShowsResource = rowShowsTarget === true && cfgPath === null;
	const showsPath = !rowShowsResource || !(isUrl || hasUriScheme(basePath));

	return (
		<div
			className={livePreview ? "omp-tool-editor omp-tool-read flex flex-col gap-1.5" : "flex flex-col gap-1.5"}
			data-live-focus={livePreview && head && !image && !isError ? "start" : undefined}
		>
			{!livePreview && (
				<div className="flex flex-col gap-0.5">
					{showsPath || conflicts > 0 ? (
						<ToolHeader>
							{rowShowsResource ? null : (
								<HeadIcon className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
							)}
							{cfgPath !== null ? (
								<span className="min-w-0 truncate text-(--sc-text-muted)">{cfgPath || t("tools.cfg.all")}</span>
							) : showsPath ? (
								<BodyPathLink path={basePath} rowShowsTarget={rowShowsTarget} />
							) : null}
							{conflicts > 0 && (
								<span className="shrink-0 text-sc-xs text-(--sc-warning)">
									{t("tools.read.conflicts", { count: conflicts })}
								</span>
							)}
						</ToolHeader>
					) : null}
					{meta.length > 0 && (
						<div className="text-sc-xs text-(--sc-text-subtle)" data-read-meta>
							{meta.join(" · ")}
						</div>
					)}
				</div>
			)}
			{image ? (
				<ToolImage
					src={image.src}
					path={details.mediaPath ?? basePath}
					label={basename(path)}
					className={`${PREVIEW_HEIGHT_LG} rounded-(--sc-radius-md) border border-(--sc-line) object-contain`}
				/>
			) : isError ? (
				<ToolErrorBox className={`${PREVIEW_SCROLL_LG} break-words text-omp-sm`}>
					{head || t("tools.read.empty")}
				</ToolErrorBox>
			) : head ? (
				<>
					<CodeBlock
						code={head}
						language={cfgPath !== null ? "yaml" : languageFromPath(basePath)}
						showLanguage={false}
						showCopy={!livePreview}
						maxHeightClass={PREVIEW_HEIGHT_LG}
						startLine={display?.startLine ?? (livePreview ? 1 : undefined)}
						lineNumbers={display?.lineNumbers?.slice(0, head.split("\n").length)}
					/>
					{omitted > 0 && (
						<div className="text-center font-mono text-omp-xs text-(--sc-text-subtle)">
							{t("tools.read.more", { count: omitted })}
						</div>
					)}
				</>
			) : (
				<ToolMutedNote>{isPartial ? t("tools.read.reading") : t("tools.read.empty")}</ToolMutedNote>
			)}
			{truncation ? (
				<TruncationNote notice={truncation} />
			) : isUrl && details.truncated === true ? (
				<div className="font-mono text-sc-xs text-(--sc-warning)">{t("tools.read.urlTruncated")}</div>
			) : null}
		</div>
	);
}
