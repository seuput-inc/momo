import { Globe } from "lucide-react";
import { resultText } from "../../../lib/format";
import { translate, useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { openExternal } from "../../../lib/open-external";
import { asRecord } from "../../../lib/wire-value";
import { LinkButton } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { resultDetails } from "./result";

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
	const text = (value: unknown) => (typeof value === "string" && value.trim() ? value.trim() : undefined);
	for (const s of Array.isArray(response?.sources) ? response.sources : []) {
		const sr = asRecord(s);
		if (!sr) continue;
		const url = webAddress(sr.url);
		const title = text(sr.title);
		const snippet = text(sr.snippet);
		if (!url && !title && !snippet) continue;
		if (url) {
			if (seen.has(url)) continue;
			seen.add(url);
		}
		sources.push({
			title,
			url,
			snippet,
			publishedDate: text(sr.publishedDate),
			ageSeconds: typeof sr.ageSeconds === "number" ? sr.ageSeconds : undefined,
		});
	}
	const searchQueries = Array.isArray(response?.searchQueries) ? response.searchQueries : [];
	return {
		error: typeof details?.error === "string" ? details.error : undefined,
		provider: typeof response?.provider === "string" && response.provider !== "none" ? response.provider : undefined,
		model: typeof response?.model === "string" ? response.model : undefined,
		authMode: typeof response?.authMode === "string" ? response.authMode : undefined,
		usage: asRecord(response?.usage),
		query: searchQueries.find((q): q is string => typeof q === "string" && q.trim().length > 0),
		answer: typeof response?.answer === "string" ? response.answer.trim() : "",
		sources,
	};
}

/** Web search: query header, markdown answer, sources with domain/age, provider metadata. */
export function WebSearchRenderer({ args, result, partialResult, isPartial, livePreview }: ToolRendererProps) {
	const t = useT();
	const effective = isPartial ? (partialResult ?? result) : result;
	const parsed = parseSearch(effective);
	const query = typeof args.query === "string" && args.query.trim() ? args.query : parsed.query;
	const answer = parsed.answer || resultText(effective).trim();
	const authShort = parsed.authMode === "oauth" ? "OAuth" : parsed.authMode === "api_key" ? "API" : parsed.authMode;
	const providerInfo = parsed.model ? `${parsed.model} @ ${parsed.provider ?? "?"}` : parsed.provider;
	const usageParts: string[] = [];
	if (parsed.usage) {
		const u = parsed.usage;
		if (typeof u.inputTokens === "number")
			usageParts.push(t("tools.websearch.inputTokens", { count: u.inputTokens }));
		if (typeof u.outputTokens === "number")
			usageParts.push(t("tools.websearch.outputTokens", { count: u.outputTokens }));
		if (typeof u.totalTokens === "number")
			usageParts.push(t("tools.websearch.totalTokens", { count: u.totalTokens }));
		if (typeof u.searchRequests === "number")
			usageParts.push(t("tools.websearch.searchRequests", { count: u.searchRequests }));
	}

	return (
		<div className={livePreview ? "omp-tool-results omp-tool-web flex flex-col gap-1.5" : "flex flex-col gap-1.5"}>
			{!livePreview && (
				<div className="flex items-center gap-1.5 font-mono text-omp-sm">
					<Globe className="size-(--sc-icon-sm) shrink-0 text-[var(--sc-link)]" />
					<span className="min-w-0 flex-1 truncate text-[var(--sc-text)]">
						{query || t("tools.websearch.fallback")}
					</span>
					{parsed.sources.length > 0 && (
						<span className="shrink-0 text-omp-xs text-[var(--sc-text-subtle)]">
							{t("tools.websearch.sources", { count: parsed.sources.length })}
						</span>
					)}
				</div>
			)}

			{parsed.error && (
				<div className="rounded bg-[var(--sc-tool-error-bg)] px-2 py-1.5 text-omp-sm text-[var(--sc-danger)]">
					{t("tools.websearch.error", { error: parsed.error })}
				</div>
			)}

			{!parsed.error && answer && (!livePreview || parsed.sources.length === 0) && (
				<div className="rounded bg-[var(--sc-surface-elevated)] px-2 py-1.5 text-omp-sm [&_.markdown-body]:text-omp-sm">
					<MarkdownRenderer content={answer} />
				</div>
			)}

			{parsed.sources.length > 0 && (
				// Orca's search results (`NativeChatSearchResults`): one framed mono list, each hit its title then its address,
				// muted, then its snippet; the site and the age ride in the link's tooltip.
				<ul
					className="space-y-0.5 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-elevated) p-2 font-mono text-sc-xs text-(--sc-text)"
					data-web-results=""
				>
					{parsed.sources.slice(0, 8).map((item, i) => {
						const age = formatAge(item.ageSeconds) || item.publishedDate || "";
						const domain = domainOf(item.url);
						const label = item.title ?? item.url ?? t("tools.websearch.resultN", { index: i + 1 });
						const openable = typeof item.url === "string" && /^https?:\/\//i.test(item.url);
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
								{openable ? (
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
								{/* Momo keeps the hit's snippet under it, muted (the live surface reads it). */}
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
			)}

			{!livePreview && (providerInfo || usageParts.length > 0) && !isPartial && (
				<div className="font-mono text-omp-xs text-[var(--sc-text-subtle)]">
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
				<div className="text-omp-sm italic text-[var(--sc-text-subtle)]">
					{isPartial ? t("tools.websearch.searching") : t("tools.websearch.noResults")}
				</div>
			)}
		</div>
	);
}
