import { extractImageDataUrl, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { ZoomableImage } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { JsonTree, parseJsonOutput } from "./JsonTree";
import { stripMetaTruncation, TruncationNote } from "./output-meta";
import { ToolTextPreview } from "./ToolTextPreview";
import { effectiveResultFallback, HIDDEN_TOOL_ARG_KEYS, ToolDetails, ToolSectionHeading } from "./tool-frame";

/** String past this length (or multiline) folds behind a disclosure row. */
const INLINE_VALUE_MAX_CHARS = 120;

/** Arguments as the card shows them: without stock's hidden keys. */
export function visibleToolArgs(args: Record<string, unknown>): Record<string, unknown> {
	return Object.fromEntries(Object.entries(args).filter(([key]) => !HIDDEN_TOOL_ARG_KEYS[key]));
}

/**
 * One value in a key/value row. Primitives render inline (short) or behind a
 * disclosure (long/multiline); objects and arrays fold into a JSON tree.
 */
function ValueView({ name, value }: { name: string; value: unknown }) {
	const t = useT();
	if (value == null || typeof value === "number" || typeof value === "boolean") {
		return (
			<span className="whitespace-pre-wrap break-words text-[var(--sc-text-muted)]">{String(value ?? "—")}</span>
		);
	}
	if (typeof value === "string" && value.length <= INLINE_VALUE_MAX_CHARS && !value.includes("\n")) {
		return <span className="whitespace-pre-wrap break-words text-[var(--sc-text-muted)]">{value}</span>;
	}
	return (
		<details className="group/kv">
			<summary className="cursor-pointer list-none text-[var(--sc-text-subtle)] transition-colors hover:text-[var(--sc-text)]">
				<span className="select-none">{t("tools.generic.expand")}</span>
				<span className="ml-1.5 tabular-nums opacity-70">
					{Array.isArray(value)
						? `[…] ${value.length}`
						: typeof value === "object"
							? `{…} ${Object.keys(value).length}`
							: ""}
				</span>
			</summary>
			<div className="mt-1">
				{typeof value === "string" ? (
					<ToolTextPreview text={value} />
				) : (
					<JsonTree hideRootKeys={false} label={name} value={value} />
				)}
			</div>
		</details>
	);
}

/** Object payload as key/value rows. */
export function KeyValueView({ value }: { value: Record<string, unknown> }) {
	const entries = Object.entries(value);
	if (entries.length === 0) return <span className="text-[var(--sc-text-subtle)]">—</span>;
	return (
		<div className="flex flex-col gap-0.5 font-mono text-omp-sm leading-[1.45]">
			{entries.map(([key, val]) => (
				<div key={key} className="flex items-start gap-2">
					<span className="shrink-0 select-none text-[var(--sc-text-subtle)]">{key}</span>
					<span className="shrink-0 select-none text-[var(--sc-line-strong)]">·</span>
					<span className="min-w-0 flex-1">
						<ValueView name={key} value={val} />
					</span>
				</div>
			))}
		</div>
	);
}

/**
 * A tool's text output as stock's default renderer shows it: `(no output)`
 * when empty, the error text on failure, a JSON tree when the text parses as
 * an object or array, markdown when the caller opts in, else plain/ANSI text.
 */
export function ToolResultBody({ text, isError, markdown }: { text: string; isError?: boolean; markdown?: boolean }) {
	const t = useT();
	const output = text.trimEnd();
	if (!output) return <div className="text-sc-xs text-(--sc-text-subtle)">{t("tools.generic.noOutput")}</div>;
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
		<div className="flex flex-col gap-1.5">
			{Object.keys(shownArgs).length > 0 && (
				<div>
					<ToolSectionHeading>{t("tools.generic.args")}</ToolSectionHeading>
					<KeyValueView value={shownArgs} />
				</div>
			)}
			{effective != null && (
				<div>
					<ToolSectionHeading className={isError ? "text-(--sc-danger)" : undefined}>
						{isPartial ? t("tools.generic.partialResult") : t("tools.generic.result")}
					</ToolSectionHeading>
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
