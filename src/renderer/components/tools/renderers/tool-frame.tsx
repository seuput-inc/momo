import { type ComponentPropsWithoutRef, type ComponentType, type ReactNode, Suspense, useState } from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { cx } from "../../../lib/format";
import { whenIdle } from "../../../lib/idle";
import { asArray, asNonEmptyString, asNumber, asRecord, asString } from "../../../lib/wire-value";
import { Skeleton } from "../../common";
import type { ToolRendererProps } from "../ToolCard";

export type TranslateFn = (key: string, params?: Record<string, string | number>) => string;

export { asArray, asNonEmptyString, asNumber, asRecord, asString };

export function asBoolean(value: unknown): boolean | undefined {
	return typeof value === "boolean" ? value : undefined;
}

export function asTrimmedString(value: unknown): string | undefined {
	if (typeof value !== "string") return undefined;
	const trimmed = value.trim();
	return trimmed.length > 0 ? trimmed : undefined;
}

export function asStringArray(value: unknown): string[] {
	return asArray(value).filter((item): item is string => typeof item === "string");
}

export function asRecords(value: unknown): Record<string, unknown>[] {
	const out: Record<string, unknown>[] = [];
	for (const item of asArray(value)) {
		const record = asRecord(item);
		if (record) out.push(record);
	}
	return out;
}

export function mapDefined<T>(value: unknown, map: (item: unknown) => T | undefined): T[] {
	const out: T[] = [];
	for (const item of asArray(value)) {
		const mapped = map(item);
		if (mapped !== undefined) out.push(mapped);
	}
	return out;
}

/** First string value found among `keys` on `record` (empty strings skipped). */
export function firstNonEmpty(record: Record<string, unknown> | undefined, ...keys: string[]): string | undefined {
	if (!record) return undefined;
	for (const key of keys) {
		const value = asNonEmptyString(record[key]);
		if (value !== undefined) return value;
	}
	return undefined;
}

/** Active result payload for renderers that show only `partialResult` while running. */
export function effectiveResult(props: Pick<ToolRendererProps, "isPartial" | "partialResult" | "result">): unknown {
	return props.isPartial ? props.partialResult : props.result;
}

/** Active result payload for renderers that fall back to `result` when `partialResult` is absent. */
export function effectiveResultFallback(
	props: Pick<ToolRendererProps, "isPartial" | "partialResult" | "result">,
): unknown {
	return props.isPartial ? (props.partialResult ?? props.result) : props.result;
}

/** Truncate long strings with a trailing ellipsis. */
export function clipText(text: string, max: number): string {
	return text.length > max ? `${text.slice(0, max)}…` : text;
}

/** Translate `${prefix}.${key}` and fall back to `fallback ?? key` when the key is absent. */
export function translateOrFallback(t: TranslateFn, prefix: string, key: string, fallback = key): string {
	const full = `${prefix}.${key}`;
	const label = t(full);
	return label === full ? fallback : label;
}

/** Internal call argument keys hidden from human-facing generic/JSON argument views. */
export const HIDDEN_TOOL_ARG_KEYS: Readonly<Record<string, true>> = {
	i: true,
	__partialJson: true,
};

/** Parse a `cfg://a/b[/save]` URL into its dotted setting path (and optional `/save` flag). */
export function parseCfgUrl(url: string, stripSave = false): { path: string; save: boolean } | null {
	const trimmed = url.trim();
	if (!/^cfg:\/\//i.test(trimmed)) return null;
	const segments = trimmed
		.slice("cfg://".length)
		.replace(/[?#].*$/s, "")
		.split(/[/.]/)
		.filter(Boolean);
	const save = stripSave && segments.length > 1 && segments.at(-1) === "save";
	if (save) segments.pop();
	return { path: segments.join("."), save };
}

/**
 * Keep tool headers eager. Load the body at idle or when an expanded row or live preview needs it; `preload` loads it
 * now (a test that renders one at once).
 */
export function idleRenderer<P extends ToolRendererProps>(
	load: () => Promise<ComponentType<P>>,
	Placeholder?: ComponentType<P>,
): ComponentType<P> & { preload: () => Promise<unknown> } {
	let loaded: ComponentType<P> | undefined;
	const preload = async () => {
		loaded = await load();
		return { default: loaded };
	};
	const Lazy = lazyChunk(preload);
	if (typeof window !== "undefined") whenIdle(() => void preload().catch(() => {}), 2000);

	function ToolBody(props: P) {
		// Pick once per mount, as in PanelViewSlot. Switching a cold row to the loaded
		// component on its next update would remount the list and lose its scroll.
		const [Body] = useState(() => loaded ?? Lazy);
		return (
			<Suspense fallback={Placeholder ? <Placeholder {...props} /> : <Skeleton className="h-16 w-full" />}>
				<Body {...props} />
			</Suspense>
		);
	}
	return Object.assign(ToolBody, { preload });
}

/** Standard tool renderer header row: icon, label/target, optional trailing badges. */
export function ToolHeader({ className, ...rest }: ComponentPropsWithoutRef<"div">) {
	return <div className={cx("flex items-center gap-1.5 font-mono text-omp-sm", className)} {...rest} />;
}

/** Quiet italic status line (pending, empty, no matches). */
export function ToolMutedNote({ className, ...rest }: ComponentPropsWithoutRef<"div">) {
	return <div className={cx("text-omp-sm italic text-(--sc-text-subtle)", className)} {...rest} />;
}

/** Inline error message box with danger-tinted background. */
export function ToolErrorBox({ className, ...rest }: ComponentPropsWithoutRef<"div">) {
	return (
		<div
			className={cx(
				"whitespace-pre-wrap rounded bg-(--sc-tool-error-bg) px-2 py-1.5 font-mono text-omp-xs text-(--sc-danger)",
				className,
			)}
			{...rest}
		/>
	);
}

/** Uppercase section label inside a tool body. */
export function ToolSectionHeading({ className, ...rest }: ComponentPropsWithoutRef<"div">) {
	return (
		<div
			className={cx("mb-0.5 text-omp-xxs font-semibold uppercase tracking-wider text-(--sc-text-subtle)", className)}
			{...rest}
		/>
	);
}

/** Lightweight collapsible `<details>` block for raw/secondary tool sections. */
export function ToolDetails({
	summary,
	children,
	defaultOpen,
}: {
	summary: ReactNode;
	children: ReactNode;
	defaultOpen?: boolean;
}) {
	return (
		<details open={defaultOpen}>
			<summary className="cursor-pointer list-none text-omp-xxs font-semibold uppercase tracking-wider text-(--sc-text-subtle) transition-colors hover:text-(--sc-text)">
				{summary}
			</summary>
			<div className="mt-1">{children}</div>
		</details>
	);
}

/** Indented `└`-prefixed tree line used in subagent/session activity cards. */
export function ToolTreeLine({
	children,
	className,
	markerClassName = "text-(--sc-text-subtle)",
}: {
	children: ReactNode;
	className?: string;
	markerClassName?: string;
}) {
	return (
		<div className={cx("flex min-w-0 items-center gap-1.5 font-mono text-sc-xs leading-relaxed", className)}>
			<span aria-hidden className={cx("shrink-0", markerClassName)}>
				└
			</span>
			{children}
		</div>
	);
}

/** Small 6px status indicator dot coloured by an explicit CSS color/token. */
export function ToolColorDot({ color, className }: { color: string; className?: string }) {
	return (
		<span aria-hidden className={cx("h-1.5 w-1.5 shrink-0 rounded-full", className)} style={{ background: color }} />
	);
}
