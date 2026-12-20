import { useState } from "react";
import { extractImageDataUrl, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { Collapse, CopyButton, DisclosureButton, PathText, SectionLabel, ZoomableImage } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { JsonTree, parseJsonOutput } from "./JsonTree";
import { stripMetaTruncation, TruncationNote } from "./output-meta";
import { ToolTextPreview } from "./ToolTextPreview";
import { effectiveResultFallback, HIDDEN_TOOL_ARG_KEYS, ToolDetails } from "./tool-frame";

/** String past this length (or multiline) folds behind a disclosure row. */
const INLINE_VALUE_MAX_CHARS = 120;

/** Arguments as the card shows them: without stock's hidden keys. */
export function visibleToolArgs(args: Record<string, unknown>): Record<string, unknown> {
	return Object.fromEntries(Object.entries(args).filter(([key]) => !HIDDEN_TOOL_ARG_KEYS[key]));
}

/** File arguments may use the provider's Path, file_path or filePath spelling. */
const PATH_FIELD = /^(?:path|file|file_?path)$/i;

export function ToolArgumentPath({ path }: { path: string }) {
	return (
		<PathText path={path} tail={10} className="flex-1 [&>span:last-child]:truncate [&>span:last-child]:max-w-full" />
	);
}

function ArgumentRow({ name, value, edit }: { name: string; value: unknown; edit: boolean }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const path = typeof value === "string" && value.length > 0 && !value.includes("\n") && PATH_FIELD.test(name);
	const label = path
		? t("tools.generic.path")
		: edit && name.toLowerCase() === "target"
			? t("tools.generic.target")
			: edit && name.toLowerCase() === "replacement"
				? t("tools.generic.replacement")
				: name;
	const fold =
		typeof value === "string"
			? !path && (value.length > INLINE_VALUE_MAX_CHARS || value.includes("\n"))
			: value != null && typeof value === "object";
	if (fold) {
		return (
			<div>
				<dt>
					<DisclosureButton
						chevron="end"
						className="omp-tool-field rounded-(--sc-radius-sm) font-medium hover:bg-(--sc-hover)"
						open={open}
						onToggle={() => setOpen(!open)}
					>
						<span className="min-w-0 truncate" title={name}>
							{label}
						</span>
						<span className="ms-auto shrink-0 rounded-(--sc-radius-sm) bg-(--sc-hover) px-2 py-0.5 font-normal text-(--sc-text-secondary) tabular-nums">
							{Array.isArray(value)
								? `[…] ${value.length} · `
								: value != null && typeof value === "object"
									? `{…} ${Object.keys(value).length} · `
									: ""}
							{t(open ? "tools.generic.collapse" : "tools.generic.expand")}
						</span>
					</DisclosureButton>
				</dt>
				<dd>
					<Collapse open={open}>
						<div className="min-w-0 pb-2">
							{typeof value === "string" ? (
								<ToolTextPreview text={value} />
							) : (
								<JsonTree hideRootKeys={false} label={label} value={value} />
							)}
						</div>
					</Collapse>
				</dd>
			</div>
		);
	}
	return (
		<div className="omp-tool-field flex items-center gap-2">
			<dt className="w-24 max-w-[35%] shrink-0 wrap-anywhere font-medium" title={name}>
				{label}
			</dt>
			<dd className="flex min-w-0 flex-1 items-center gap-1">
				{path ? (
					<>
						<ToolArgumentPath path={value} />
						<CopyButton label={t("tools.generic.copyPath")} text={value} />
					</>
				) : (
					<span className="min-w-0 font-mono whitespace-pre-wrap wrap-anywhere text-(--sc-text-muted)">
						{String(value ?? "—")}
					</span>
				)}
			</dd>
		</div>
	);
}

export function KeyValueView({ value, label }: { value: Record<string, unknown>; label?: string }) {
	// Only the paired edit fields have these meanings. A lone target can be anything.
	const edit =
		(typeof value.Target === "string" && typeof value.Replacement === "string") ||
		(typeof value.target === "string" && typeof value.replacement === "string");
	return (
		<dl aria-label={label} className="min-w-0 divide-y divide-(--sc-line) text-sc-xs text-(--sc-text-secondary)">
			{Object.entries(value).map(([name, item]) => (
				<ArgumentRow edit={edit} key={name} name={name} value={item} />
			))}
		</dl>
	);
}

export function ToolResultBody({ text, isError, markdown }: { text: string; isError?: boolean; markdown?: boolean }) {
	const t = useT();
	const output = text.trimEnd();
	if (!output) return null;
	if (isError) return <ToolTextPreview isError text={output} />;
	const json = parseJsonOutput(output);
	if (json.ok) return <JsonTree label={t("tools.generic.result")} value={json.value} />;
	if (markdown) {
		return (
			<div className="text-sc-sm">
				<MarkdownRenderer content={output} />
			</div>
		);
	}
	return <ToolTextPreview text={output} />;
}

export function GenericRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial } = props;
	const t = useT();
	const effective = effectiveResultFallback(props);
	// Image-only results render as images instead of dumping base64 as text.
	const image = extractImageDataUrl(effective);
	const details = resultDetails(effective);
	const { body, truncation } = stripMetaTruncation(resultText(effective), details);
	const shownArgs = visibleToolArgs(args);
	const shownDetails = details ? Object.fromEntries(Object.entries(details).filter(([key]) => key !== "meta")) : {};
	return (
		<div className="flex min-w-0 flex-col gap-2">
			{Object.keys(shownArgs).length > 0 && (
				<div>
					{!props.livePreview && <SectionLabel as="div">{t("tools.generic.args")}</SectionLabel>}
					<KeyValueView label={t("tools.generic.args")} value={shownArgs} />
				</div>
			)}
			{(image || body.trim() || truncation || isError) && (
				<div>
					<SectionLabel as="div" className="mb-1">
						{isError ? (
							<span className="text-(--sc-danger)">{t("tools.status.failed")}</span>
						) : isPartial ? (
							t("tools.generic.partialResult")
						) : (
							t("tools.generic.result")
						)}
					</SectionLabel>
					{image ? (
						<ZoomableImage
							src={image}
							alt={t("tools.image.alt")}
							className="max-h-72 rounded-(--sc-radius-md) border border-(--sc-line) object-contain"
						/>
					) : (
						<ToolResultBody isError={isError} text={body} />
					)}
					{truncation && <TruncationNote notice={truncation} />}
				</div>
			)}
			{Object.keys(shownDetails).length > 0 && (
				<ToolDetails summary={t("tools.generic.details")}>
					<KeyValueView value={shownDetails} />
				</ToolDetails>
			)}
		</div>
	);
}
