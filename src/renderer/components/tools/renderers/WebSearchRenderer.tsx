import { Globe } from "lucide-react";
import { resultDetails, resultText } from "../../../lib/format";
import { translate, useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { isExternalWebUrl, openExternal } from "../../../lib/open-external";
import { useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { LinkButton } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { ToolSurface } from "./ToolTextPreview";
import {
	asArray,
	asNumber,
	asRecord,
	asString,
	asTrimmedString,
	effectiveResultFallback,
	ToolErrorBox,
	ToolHeader,
	ToolMutedNote,
} from "./tool-frame";

/**
 * Web search wire shape: `{ content: [{ type: "text", text }], details }`
 * where `details` is `SearchRenderDetails`
 * (packages/coding-agent/src/web/search/render.ts):
 *   { response: { provider, answer?, sources, searchQueries?, model?,
 *                 authMode?, usage? }, error? }
 * Each source: { title, url, snippet?, publishedDate?, ageSeconds?, author? }.
 */

interface SearchSource {
	title?: string;
	url?: string;
	snippet?: string;
	publishedDate?: string;
	ageSeconds?: number;
}

interface SearchParsed {
	error?: string;
	provider?: string;
	model?: string;
	authMode?: string;
	usage?: Record<string, unknown>;
	query?: string;
	answer: string;
	sources: SearchSource[];
}

/** Mirrors formatAge in packages/utils/src/format.ts. */
function formatAge(ageSeconds: number | undefined): string {
	if (!ageSeconds) return "";
	const mins = Math.floor(ageSeconds / 60);
	const hours = Math.floor(mins / 60);
	const days = Math.floor(hours / 24);
	if (days > 30) return translate("time.monthsAgo", { count: Math.floor(days / 30) });
	if (days > 6) return translate("time.weeksAgo", { count: Math.floor(days / 7) });
	if (days > 0) return translate("time.daysAgo", { count: days });
	if (hours > 0) return translate("time.hoursAgo", { count: hours });
	if (mins > 0) return translate("time.minutesAgo", { count: mins });
	return translate("time.justNow");
}

function domainOf(url: string | undefined): string {
	if (!url) return "";
	try {
		return new URL(url).hostname.replace(/^www\./, "");
	} catch {
		return "";
	}
}

/** An http(s) address, normalized, or undefined: no other scheme opens from the list, and none with a login in it. */
function webAddress(value: unknown): string | undefined {
	if (typeof value !== "string") return undefined;
	const trimmed = value.trim();
	if (!/^https?:\/\//i.test(trimmed)) return undefined;
	try {
		const parsed = new URL(trimmed);
		return parsed.hostname && !parsed.username && !parsed.password ? parsed.href : undefined;
	} catch {
		return undefined;
	}
}

function parseSearch(result: unknown): SearchParsed {
	const details = resultDetails(result);
	const response = asRecord(details?.response);
	// Cleaned before anything counts them (Orca's `toolWebSearchResults`): text trimmed, an address that is no web
	// address dropped (its title and snippet kept), a hit with nothing left dropped, and a repeated address listed once.
	const sources: SearchSource[] = [];
	const seen = new Set<string>();
	for (const s of asArray(response?.sources)) {
		const sr = asRecord(s);
		if (!sr) continue;
		const url = webAddress(sr.url);
		const title = asTrimmedString(sr.title);
		const snippet = asTrimmedString(sr.snippet);
		if (!url && !title && !snippet) continue;
		if (url) {
			if (seen.has(url)) continue;
			seen.add(url);
		}
		sources.push({
			title,
			url,
			snippet,
			publishedDate: asTrimmedString(sr.publishedDate),
			ageSeconds: asNumber(sr.ageSeconds),
		});
	}
	const provider = asString(response?.provider);
	return {
		error: asString(details?.error),
		provider: provider && provider !== "none" ? provider : undefined,
		model: asString(response?.model),
		authMode: asString(response?.authMode),
		usage: asRecord(response?.usage),
		query: asArray(response?.searchQueries).find((q): q is string => asTrimmedString(q) !== undefined),
		answer: asTrimmedString(response?.answer) ?? "",
		sources,
	};
}

/** Web search: query header, markdown answer, sources with domain/age, provider metadata. */
export function WebSearchRenderer(props: ToolRendererProps) {
	const { args, isPartial, livePreview } = props;
	const t = useT();
	const workspace = useWorkspaceAccess();
	const effective = effectiveResultFallback(props);
	const parsed = parseSearch(effective);
	const query = asTrimmedString(args.query) ? asString(args.query) : parsed.query;
	const answer = parsed.answer || resultText(effective).trim();
	const authShort = parsed.authMode === "oauth" ? "OAuth" : parsed.authMode === "api_key" ? "API" : parsed.authMode;
	const providerInfo = parsed.model ? `${parsed.model} @ ${parsed.provider ?? "?"}` : parsed.provider;
	const usageParts: string[] = [];
	if (parsed.usage) {
		for (const [field, key] of [
			["inputTokens", "tools.websearch.inputTokens"],
			["outputTokens", "tools.websearch.outputTokens"],
			["totalTokens", "tools.websearch.totalTokens"],
			["searchRequests", "tools.websearch.searchRequests"],
		] as const) {
			const count = asNumber(parsed.usage[field]);
			if (count !== undefined) usageParts.push(t(key, { count }));
		}
	}

	return (
		<div className={livePreview ? "omp-tool-results omp-tool-web flex flex-col gap-1.5" : "flex flex-col gap-1.5"}>
			{!livePreview && (
				<ToolHeader>
					<Globe className="size-(--sc-icon-sm) shrink-0 text-(--sc-link)" />
					<span className="min-w-0 flex-1 truncate text-(--sc-text)">
						{query || t("tools.websearch.fallback")}
					</span>
					{parsed.sources.length > 0 && (
						<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">
							{t("tools.websearch.sources", { count: parsed.sources.length })}
						</span>
					)}
				</ToolHeader>
			)}

			{parsed.error && (
				<ToolErrorBox className="font-sans text-omp-sm">
					{t("tools.websearch.error", { error: parsed.error })}
				</ToolErrorBox>
			)}

			{!parsed.error && answer && (!livePreview || parsed.sources.length === 0) && (
				<ToolSurface className="py-1.5 font-sans [&_.markdown-body]:text-omp-sm">
					<MarkdownRenderer content={answer} />
				</ToolSurface>
			)}

			{parsed.sources.length > 0 && (
				<ToolSurface className="rounded-(--sc-radius-lg) border border-(--sc-line) p-2 text-sc-xs text-(--sc-text)">
					<ul className="space-y-0.5" data-web-results="">
						{parsed.sources.slice(0, 8).map((item, i) => {
							const age = formatAge(item.ageSeconds) || item.publishedDate || "";
							const domain = domainOf(item.url);
							const label = item.title ?? item.url ?? t("tools.websearch.resultN", { index: i + 1 });
							const tooltip = [item.url, [domain, age].filter(Boolean).join(" · "), item.snippet]
								.filter(Boolean)
								.join("\n");
							const words = (
								<>
									{label}
									{item.url && label !== item.url ? (
										<span className="ms-1.5 text-(--sc-text-subtle)">{item.url}</span>
									) : null}
								</>
							);
							return (
								<li className="min-w-0" key={item.url ?? i}>
									{item.url && (workspace || isExternalWebUrl(item.url)) ? (
										<LinkButton
											className="block w-full min-w-0 truncate text-start underline underline-offset-2"
											onClick={() => openExternal(item.url as string)}
											title={tooltip}
											tone="inherit"
										>
											{words}
										</LinkButton>
									) : (
										<span className="block truncate" title={tooltip}>
											{words}
										</span>
									)}
									{item.snippet ? (
										<span className="block truncate font-sans text-(--sc-text-subtle)">{item.snippet}</span>
									) : null}
								</li>
							);
						})}
						{parsed.sources.length > 8 && (
							<li className="text-(--sc-text-subtle)">
								{t("tools.websearch.more", { count: parsed.sources.length - 8 })}
							</li>
						)}
					</ul>
				</ToolSurface>
			)}

			{!livePreview && (providerInfo || usageParts.length > 0) && !isPartial && (
				<div className="font-mono text-omp-xs text-(--sc-text-subtle)">
					{providerInfo && (
						<span>
							{providerInfo}
							{authShort ? ` (${authShort})` : ""}
						</span>
					)}
					{providerInfo && usageParts.length > 0 && " · "}
					{usageParts.join(" · ")}
				</div>
			)}

			{!parsed.error && !answer && parsed.sources.length === 0 && (
				<ToolMutedNote>{isPartial ? t("tools.websearch.searching") : t("tools.websearch.noResults")}</ToolMutedNote>
			)}
		</div>
	);
}
