import { Braces } from "lucide-react";
import { resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { CodeBlock } from "../../chat/CodeBlock";
import type { ToolRendererProps } from "../ToolCard";
import { ToolSurface, ToolTextPreview } from "./ToolTextPreview";
import { asNumber, asRecord, asString, effectiveResult, firstNonEmpty, ToolColorDot, ToolHeader } from "./tool-frame";

/**
 * LSP wire shape: `{ content: [{ type: "text", text }], details }` where
 * `details` is `LspToolDetails` (packages/coding-agent/src/lsp/types.ts).
 */

interface DiagItem {
	file?: string;
	line: number;
	col: number;
	severity: string;
	message: string;
}

interface RefGroup {
	file: string;
	locs: Array<{ line: number; col: number }>;
}

interface SymbolItem {
	icon: string;
	name: string;
	line: number;
	indent: number;
}

type LspResult =
	| { kind: "hover"; lang: string; code: string; before: string; after: string }
	| { kind: "diagnostics"; errors: number; warnings: number; items: DiagItem[] }
	| { kind: "references"; noun: string; count: number; groups: RefGroup[] }
	| { kind: "symbols"; file: string; symbols: SymbolItem[] }
	| { kind: "generic" };

const DIAG_NOUNS: Record<string, true> = { error: true, warning: true, info: true, hint: true };
const MAX_ITEMS = 50;

const FLAT_DIAG_RE = /^(.*):(\d+):(\d+)\s+\[(\w+)\]\s*(.*)$/;
const GROUPED_DIAG_RE = /^(\d+):(\d+)\s+\[(\w+)\]\s*(.*)$/;
const GROUP_HEADER_RE = /^(#+)\s+(.+)$/;
const REF_LINE_RE = /^(.+):(\d+):(\d+)$/;
const SYMBOL_LINE_RE = /^(\s*)(\S+)\s+(.+?)\s*@\s*line\s*(\d+)/;

function countMatch(text: string, noun: string): number {
	const m = text.match(new RegExp(`(\\d+)\\s+${noun}\\(s\\)`));
	return m ? Number.parseInt(m[1], 10) : 0;
}

function parseDiagnosticItems(lines: string[]): DiagItem[] {
	const items: DiagItem[] = [];
	const dirParts: string[] = [];
	let currentFile: string | undefined;
	for (const raw of lines) {
		const header = raw.match(GROUP_HEADER_RE);
		if (header) {
			dirParts.length = Math.max(0, header[1].length - 1);
			if (header[2].endsWith("/")) dirParts.push(header[2]);
			else currentFile = dirParts.join("") + header[2];
			continue;
		}
		const line = raw.trim();
		if (!line) continue;
		const flat = line.match(FLAT_DIAG_RE);
		const grouped = flat ? null : line.match(GROUPED_DIAG_RE);
		if (flat) {
			items.push({
				file: flat[1] || currentFile,
				line: Number.parseInt(flat[2], 10),
				col: Number.parseInt(flat[3], 10),
				severity: flat[4].toLowerCase(),
				message: flat[5],
			});
		} else if (grouped) {
			items.push({
				file: currentFile,
				line: Number.parseInt(grouped[1], 10),
				col: Number.parseInt(grouped[2], 10),
				severity: grouped[3].toLowerCase(),
				message: grouped[4],
			});
		}
		if (items.length >= MAX_ITEMS) break;
	}
	return items;
}

function parseLspText(text: string): LspResult {
	const codeBlockMatch = text.match(/```(\w*)\n([\s\S]*?)```/);
	if (codeBlockMatch) {
		const index = codeBlockMatch.index ?? 0;
		return {
			kind: "hover",
			lang: codeBlockMatch[1] || "plaintext",
			code: codeBlockMatch[2].trim(),
			before: text.slice(0, index).trim(),
			after: text.slice(index + codeBlockMatch[0].length).trim(),
		};
	}

	const foundMatch = text.match(/(\d+)\s+((?:\w+\s+)?\w+)\(s\)/);
	if (foundMatch && DIAG_NOUNS[foundMatch[2]]) {
		return {
			kind: "diagnostics",
			errors: countMatch(text, "error"),
			warnings: countMatch(text, "warning"),
			items: parseDiagnosticItems(text.split("\n")),
		};
	}
	if (foundMatch) {
		const byFile = new Map<string, Array<{ line: number; col: number }>>();
		let remaining = MAX_ITEMS;
		for (const raw of text.split("\n")) {
			if (remaining <= 0) break;
			const loc = raw.trim().match(REF_LINE_RE);
			if (!loc) continue;
			const list = byFile.get(loc[1]) ?? [];
			list.push({ line: Number.parseInt(loc[2], 10), col: Number.parseInt(loc[3], 10) });
			byFile.set(loc[1], list);
			remaining--;
		}
		return {
			kind: "references",
			noun: foundMatch[2],
			count: Number.parseInt(foundMatch[1], 10),
			groups: [...byFile.entries()].map(([file, locs]) => ({ file, locs })),
		};
	}

	const symbolsMatch = text.match(/Symbols in (.+):/);
	if (symbolsMatch) {
		const symbols: SymbolItem[] = [];
		for (const raw of text.split("\n")) {
			const m = raw.match(SYMBOL_LINE_RE);
			if (m) symbols.push({ indent: m[1].length, icon: m[2], name: m[3], line: Number.parseInt(m[4], 10) });
			if (symbols.length >= MAX_ITEMS) break;
		}
		return { kind: "symbols", file: symbolsMatch[1], symbols };
	}

	return { kind: "generic" };
}

const SEVERITY_COLOR: Record<string, string> = {
	error: "var(--sc-danger)",
	warning: "var(--sc-warning)",
	info: "var(--sc-md-link)",
	information: "var(--sc-md-link)",
	hint: "var(--sc-text-subtle)",
};

/** LSP: operation badge + typed result (hover / diagnostics / references / symbols). */
export function LspRenderer(props: ToolRendererProps) {
	const { args, isError } = props;
	const t = useT();
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const text = resultText(effective);
	const parsed = parseLspText(text);
	// Stock tools/lsp.ts parseLspDiagnostics: server status lines matched by wording, never by glyph.
	const statusLines = text.split("\n").map(line => line.trim().replace(/^[✗✘×⚠!]\s*/u, ""));
	const serverFailures = statusLines.filter(line => /\ball language servers failed\b/.test(line));
	const serverWarnings = statusLines.filter(line => /\bsome servers failed\b/.test(line));
	const operation = (firstNonEmpty(args, "action", "operation") ?? asString(details?.action) ?? "lsp").replace(
		/_/g,
		" ",
	);
	const request = asRecord(details?.request);
	const requestFile = asString(request?.file);
	const requestLine = asNumber(request?.line);
	const requestSymbol = firstNonEmpty(request, "symbol", "query") ?? asString(args.symbol);

	const countLabel =
		parsed.kind === "diagnostics"
			? t("tools.diagnostics.count", { count: Math.max(parsed.errors + parsed.warnings, parsed.items.length) })
			: parsed.kind === "references"
				? t("tools.lsp.results", { count: parsed.count })
				: parsed.kind === "symbols"
					? t("tools.lsp.results", { count: parsed.symbols.length })
					: "";

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Braces className="size-(--sc-icon-sm) shrink-0 text-(--sc-syntax-type)" />
				<span className="rounded bg-(--sc-syntax-type)/15 px-1 py-px text-omp-xxs font-semibold uppercase tracking-wider text-(--sc-syntax-type)">
					{operation}
				</span>
				{requestFile && (
					<span className="truncate text-(--sc-status-path)" title={requestFile}>
						{requestFile}
						{requestLine != null ? `:${requestLine}` : ""}
					</span>
				)}
				{requestSymbol && <span className="truncate text-(--sc-text)">{requestSymbol}</span>}
				<span className="ml-auto shrink-0 text-omp-xs text-(--sc-text-subtle)">{countLabel}</span>
			</ToolHeader>

			{parsed.kind === "hover" && (
				<div className="flex flex-col gap-1">
					{parsed.before && (
						<div className="whitespace-pre-wrap text-omp-sm leading-[1.45] text-(--sc-text-muted)">
							{parsed.before}
						</div>
					)}
					<CodeBlock code={parsed.code} language={parsed.lang} maxHeightClass="max-h-56" />
					{parsed.after && (
						<div className="line-clamp-3 whitespace-pre-wrap text-omp-sm leading-[1.45] text-(--sc-text-muted)">
							{parsed.after}
						</div>
					)}
				</div>
			)}

			{parsed.kind === "diagnostics" && (
				<div className="flex flex-col gap-1">
					<div className="flex items-center gap-1.5 font-mono text-omp-xs">
						{parsed.errors > 0 && (
							<span className="rounded bg-(--sc-danger)/15 px-1 py-px font-semibold text-(--sc-danger)">
								{t("tools.lsp.errors", { count: parsed.errors })}
							</span>
						)}
						{parsed.warnings > 0 && (
							<span className="rounded bg-(--sc-warning)/15 px-1 py-px font-semibold text-(--sc-warning)">
								{t("tools.lsp.warnings", { count: parsed.warnings })}
							</span>
						)}
						{parsed.errors === 0 && parsed.warnings === 0 && serverFailures.length === 0 && (
							<span className="text-(--sc-text-subtle)">{text.trim() || "OK"}</span>
						)}
					</div>
					{parsed.items.length > 0 && (
						<ToolSurface className="max-h-56 overflow-auto leading-[1.6]">
							{parsed.items.map((item, i) => (
								<div key={i} className="flex gap-2 transition-colors hover:bg-(--sc-selected)/50">
									<ToolColorDot
										className="mt-1.5"
										color={SEVERITY_COLOR[item.severity] ?? "var(--sc-text-subtle)"}
									/>
									{item.file && (
										<span className="w-44 shrink-0 truncate text-(--sc-status-path)" title={item.file}>
											{item.file}:{item.line}:{item.col}
										</span>
									)}
									<span className="min-w-0 flex-1 truncate text-(--sc-text-muted)" title={item.message}>
										{item.message}
									</span>
								</div>
							))}
						</ToolSurface>
					)}
				</div>
			)}

			{parsed.kind === "references" && (
				<ToolSurface className="max-h-56 overflow-auto leading-[1.6]">
					{parsed.groups.map(group => (
						<div key={group.file}>
							<div className="flex gap-2">
								<span className="min-w-0 flex-1 truncate text-(--sc-md-link)" title={group.file}>
									{group.file}
								</span>
								<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">
									{t("tools.lsp.locations", { count: group.locs.length })}
								</span>
							</div>
							{group.locs.map((loc, i) => (
								<div key={i} className="flex gap-2 pl-4 text-(--sc-text-muted)">
									<span>{t("tools.lsp.location", { line: loc.line, column: loc.col })}</span>
								</div>
							))}
						</div>
					))}
					{parsed.groups.length === 0 && (
						<div className="whitespace-pre-wrap text-(--sc-text-muted)">{text.trim()}</div>
					)}
				</ToolSurface>
			)}

			{parsed.kind === "symbols" && (
				<ToolSurface className="max-h-56 overflow-auto leading-[1.6]">
					{parsed.symbols.map((sym, i) => (
						<div key={i} className="flex gap-2" style={{ paddingLeft: `${Math.min(sym.indent, 8) * 10}px` }}>
							<span className="min-w-0 flex-1 truncate text-(--sc-md-link)">
								{sym.icon} {sym.name}
							</span>
							<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">
								{t("tools.lsp.line", { line: sym.line })}
							</span>
						</div>
					))}
					{parsed.symbols.length === 0 && (
						<div className="whitespace-pre-wrap text-(--sc-text-muted)">{text.trim()}</div>
					)}
				</ToolSurface>
			)}

			{(serverFailures.length > 0 || serverWarnings.length > 0) && (
				<div className="flex flex-col gap-0.5 text-omp-sm" data-lsp-server-status>
					{serverFailures.map((line, i) => (
						<div key={`f${i}`} className="text-(--sc-danger)">
							{line}
						</div>
					))}
					{serverWarnings.map((line, i) => (
						<div key={`w${i}`} className="text-(--sc-warning)">
							{line}
						</div>
					))}
				</div>
			)}

			{parsed.kind === "generic" && text && serverFailures.length === 0 && (
				<ToolTextPreview text={text} isError={isError} />
			)}
		</div>
	);
}
