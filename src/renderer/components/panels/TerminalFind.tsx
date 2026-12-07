import type { ISearchOptions } from "@xterm/addon-search";
import { useCallback, useEffect, useState } from "react";
import { useT } from "../../lib/i18n";
import { FindBar, PopoverSurface } from "../common";
import { SearchOptionToggles } from "./panel-primitives";

/** What the find bar needs of xterm's search addon (`@xterm/addon-search`). */
export interface TerminalSearch {
	findNext(term: string, options?: ISearchOptions): boolean;
	findPrevious(term: string, options?: ISearchOptions): boolean;
	clearDecorations(): void;
	onDidChangeResults(listener: (results: { resultIndex: number; resultCount: number }) => void): {
		dispose(): void;
	};
}

// xterm draws decorations from hex colours only; these stay readable over every theme (Orca #612).
const DECORATIONS = {
	matchBackground: "#5c4a00",
	matchBorder: "#5c4a00",
	matchOverviewRuler: "#ffcc00",
	activeMatchBackground: "#c4580e",
	activeMatchBorder: "#ffcf6b",
	activeMatchColorOverviewRuler: "#ff9900",
};

/** Drops decoration width errors on narrow/unreflowed screens (Orca `terminal-search-safe-find.ts`). */
function safeFind(find: () => boolean): void {
	try {
		find();
	} catch (error) {
		if (!(error instanceof Error && /only accepts positive integers/i.test(error.message))) throw error;
	}
}

/** Scrollback find bar (Orca `TerminalSearch.tsx`): incremental search, case/regex toggles, Enter/Shift+Enter/Esc. */
export function TerminalFind({ search, onClose }: { search: TerminalSearch; onClose: () => void }) {
	const t = useT();
	const [query, setQuery] = useState("");
	const [caseSensitive, setCaseSensitive] = useState(false);
	const [regex, setRegex] = useState(false);
	const [results, setResults] = useState({ resultIndex: -1, resultCount: 0 });
	const options = useCallback(
		(incremental: boolean): ISearchOptions => ({ caseSensitive, regex, incremental, decorations: DECORATIONS }),
		[caseSensitive, regex],
	);

	useEffect(() => {
		const subscription = search.onDidChangeResults(setResults);
		return () => {
			subscription.dispose();
			search.clearDecorations();
		};
	}, [search]);

	useEffect(() => {
		if (!query) {
			search.clearDecorations();
			setResults({ resultIndex: -1, resultCount: 0 });
			return;
		}
		safeFind(() => search.findNext(query, options(true)));
	}, [query, search, options]);

	// xterm reports -1 once matches pass its highlight limit.
	const status = !query
		? ""
		: results.resultCount === 0
			? t("panel.terminal.find.none")
			: results.resultIndex === -1
				? `${results.resultCount}+`
				: `${results.resultIndex + 1}/${results.resultCount}`;

	return (
		<div className="absolute top-2 right-3 z-10" data-terminal-find>
			<PopoverSurface className="w-80 max-w-[calc(100%-1rem)] p-1.5">
				<FindBar
					autoFocus
					canStep={Boolean(query)}
					className="flex items-center gap-1"
					closeLabel={t("panel.terminal.find.close")}
					label={t("panel.terminal.find.label")}
					nextLabel={t("panel.terminal.find.next")}
					onClose={onClose}
					onQuery={setQuery}
					onStep={dir =>
						query &&
						safeFind(() =>
							dir > 0 ? search.findNext(query, options(false)) : search.findPrevious(query, options(false)),
						)
					}
					previousLabel={t("panel.terminal.find.previous")}
					query={query}
					status={status}
					tools={
						<SearchOptionToggles
							items={[
								{
									kind: "case",
									label: t("panel.terminal.find.case"),
									pressed: caseSensitive,
									onToggle: () => setCaseSensitive(on => !on),
								},
								{
									kind: "regex",
									label: t("panel.terminal.find.regex"),
									pressed: regex,
									onToggle: () => setRegex(on => !on),
								},
							]}
						/>
					}
				/>
			</PopoverSurface>
		</div>
	);
}
