/**
 * Search in file contents (C46/C47): debounced `fs.search` with Match case / Whole word /
 * Regex toggles and filename glob; hits group by file and open the viewer at the line.
 */
import { FileText } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { IpcFsSearchResult } from "../../../shared/ipc-types";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { useT } from "../../lib/i18n";
import { useUiStore } from "../../stores/ui";
import { EmptyState, InlineNotice, PathText, SearchField, SkeletonRows } from "../common";
import { SearchOptionToggles } from "./panel-primitives";

const SEARCH_DEBOUNCE_MS = 250;

type SearchState =
	| { status: "idle" }
	| { status: "searching" }
	| { status: "done"; result: IpcFsSearchResult }
	| { status: "error"; failure: InlineFailure };

export function FileContentSearch({ tabId, focusSeq }: { tabId: string | undefined; focusSeq: number }) {
	const t = useT();
	const openFilePreview = useUiStore(s => s.openFilePreview);
	const [query, setQuery] = useState("");
	const [glob, setGlob] = useState("");
	const [opts, setOpts] = useState({ matchCase: false, wholeWord: false, regex: false });
	const [state, setState] = useState<SearchState>({ status: "idle" });
	const field = useRef<HTMLInputElement>(null);
	const version = useRef(0);

	// biome-ignore lint/correctness/useExhaustiveDependencies: focusSeq is the request to focus again.
	useEffect(() => {
		field.current?.focus();
		field.current?.select();
	}, [focusSeq]);

	useEffect(() => {
		const current = ++version.current;
		if (!query) {
			setState({ status: "idle" });
			return;
		}
		setState({ status: "searching" });
		const fail = (err: unknown) => {
			if (current === version.current)
				setState({ status: "error", failure: inlineFailure(err, t("filesPanel.contentSearch.failed")) });
		};
		const timer = window.setTimeout(() => {
			void window.omp.fs.search({ query, ...opts, glob }, tabId).then(result => {
				if (current !== version.current) return;
				if (result.ok) setState({ status: "done", result });
				else fail(result);
			}, fail);
		}, SEARCH_DEBOUNCE_MS);
		return () => window.clearTimeout(timer);
	}, [query, glob, opts, tabId, t]);

	const groups = new Map<string, { line: number; text: string }[]>();
	if (state.status === "done") {
		for (const { path, line, text } of state.result.matches) {
			const lines = groups.get(path) ?? [];
			if (lines.length === 0) groups.set(path, lines);
			lines.push({ line, text });
		}
	}

	const toggle = (key: keyof typeof opts) => () => setOpts(prev => ({ ...prev, [key]: !prev[key] }));

	return (
		<div className="flex min-h-0 flex-1 flex-col" data-files-content-search>
			<div className="flex shrink-0 flex-col gap-1.5 border-b border-(--sc-line) px-3 py-2">
				<div className="flex min-w-0 items-center gap-0.5">
					<div className="min-w-0 flex-1">
						<SearchField
							ref={field}
							controlSize="sm"
							label={t("filesPanel.contentSearch.query")}
							placeholder={t("filesPanel.contentSearch.query")}
							value={query}
							onValueChange={setQuery}
						/>
					</div>
					<SearchOptionToggles
						items={[
							{
								kind: "case",
								label: t("filesPanel.contentSearch.matchCase"),
								pressed: opts.matchCase,
								onToggle: toggle("matchCase"),
							},
							{
								kind: "word",
								label: t("filesPanel.contentSearch.wholeWord"),
								pressed: opts.wholeWord,
								onToggle: toggle("wholeWord"),
							},
							{
								kind: "regex",
								label: t("filesPanel.contentSearch.regex"),
								pressed: opts.regex,
								onToggle: toggle("regex"),
							},
						]}
					/>
				</div>
				{/* The result count shares the glob field's line, never a line of its own above the results. */}
				<div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
					<input
						aria-label={t("filesPanel.contentSearch.glob")}
						className="h-(--sc-control-sm) min-w-32 flex-1 rounded-(--sc-radius-sm) border border-(--sc-line-strong) bg-(--sc-surface-input) px-2 font-mono text-sc-xs text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
						placeholder={t("filesPanel.contentSearch.globPlaceholder")}
						spellCheck={false}
						autoCapitalize="none"
						value={glob}
						onChange={event => setGlob(event.target.value)}
					/>
					{state.status === "done" && groups.size > 0 && (
						<span
							className="text-sc-xs whitespace-nowrap tabular-nums text-(--sc-text-subtle)"
							data-content-search-count
						>
							{t(
								state.result.limited ? "filesPanel.contentSearch.countMore" : "filesPanel.contentSearch.count",
								{
									matches: state.result.matches.length,
									files: groups.size,
									matchPlural: state.result.matches.length === 1 ? "" : "es",
									filePlural: groups.size === 1 ? "" : "s",
								},
							)}
						</span>
					)}
				</div>
			</div>
			<div className="min-h-0 flex-1 overflow-y-auto px-1 pb-2" aria-live="polite">
				{state.status === "idle" || (state.status === "done" && groups.size === 0) ? (
					<EmptyState
						icon={<FileText />}
						size="sm"
						title={t(state.status === "idle" ? "filesPanel.contentSearch.hint" : "filesPanel.contentSearch.none")}
					/>
				) : state.status === "searching" ? (
					<SkeletonRows
						className="py-1"
						label={t("filesPanel.contentSearch.searching")}
						widths={[64, 48, 72, 40, 58]}
					/>
				) : state.status === "error" ? (
					<div className="p-3">
						<InlineNotice tone="danger" title={state.failure.message} detail={state.failure.cause} live />
					</div>
				) : (
					<ul className="pt-1">
						{[...groups].map(([path, lines]) => (
							<li key={path} className="pb-1">
								<div className="px-2 py-1 text-sc-sm font-medium" data-content-search-file={path}>
									<PathText className="font-sans text-(--sc-text)" path={path} />
								</div>
								<ul>
									{lines.map(hit => (
										<li key={hit.line}>
											{/* controls-ok: a search hit's line is a dense 20 px row (line number, text) */}
											<button
												type="button"
												className="flex w-full min-w-0 items-baseline gap-2 rounded-(--sc-radius-sm) px-2 py-0.5 text-left text-sc-xs hover:bg-(--sc-hover) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
												onClick={() => openFilePreview(path, { line: hit.line })}
											>
												<span className="w-8 shrink-0 text-right tabular-nums text-(--sc-text-subtle)">
													{hit.line}
												</span>
												<span className="min-w-0 flex-1 truncate font-mono text-(--sc-text-muted)">
													{hit.text.trim()}
												</span>
											</button>
										</li>
									))}
								</ul>
							</li>
						))}
					</ul>
				)}
			</div>
		</div>
	);
}
