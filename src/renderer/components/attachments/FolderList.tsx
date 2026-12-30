import { ChevronLeft, ChevronRight } from "lucide-react";
import { type ReactNode, useDeferredValue, useMemo, useRef, useState } from "react";
import { uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { EmptyState, IconButton, SearchField } from "../common";

const PAGE = 40;

/** Keep the entire review searchable and keyboard reachable without mounting up to 100,000 controls. */
export function FolderList<T>({
	rows,
	name,
	render,
}: {
	rows: readonly T[];
	name: (row: T) => string;
	render: (row: T) => ReactNode;
}) {
	const t = useT();
	const [query, setQuery] = useState("");
	const [page, setPage] = useState(0);
	const list = useRef<HTMLUListElement>(null);
	const needle = useDeferredValue(query.trim().toLowerCase());
	const matches = useMemo(
		() => (needle ? rows.filter(row => name(row).toLowerCase().includes(needle)) : rows),
		[rows, name, needle],
	);
	const start = Math.min(page, Math.max(0, Math.ceil(matches.length / PAGE) - 1)) * PAGE;
	const move = (index: number) => {
		if (list.current) list.current.scrollTop = 0;
		setPage(index);
	};
	const count = (n: number) => n.toLocaleString(uiLocale());
	return (
		<>
			{rows.length > PAGE && (
				<div className="flex flex-wrap items-center gap-1">
					<div className="min-w-28 flex-1">
						<SearchField
							label={t("folders.search")}
							placeholder={t("folders.search")}
							value={query}
							onValueChange={value => {
								setQuery(value);
								move(0);
							}}
						/>
					</div>
					<div className="flex items-center gap-1">
						<span className="text-sc-xs text-(--sc-text-muted) tabular-nums" role="status">
							{count(matches.length ? start + 1 : 0)}–{count(Math.min(start + PAGE, matches.length))} /{" "}
							{count(matches.length)}
						</span>
						<IconButton
							label={t("folders.previous")}
							icon={<ChevronLeft />}
							disabled={!start}
							onClick={() => move(start / PAGE - 1)}
						/>
						<IconButton
							label={t("folders.next")}
							icon={<ChevronRight />}
							disabled={start + PAGE >= matches.length}
							onClick={() => move(start / PAGE + 1)}
						/>
					</div>
				</div>
			)}
			{matches.length ? (
				<ul
					className="max-h-[36vh] divide-y divide-(--sc-line) overflow-y-auto overscroll-contain text-sc-sm"
					ref={list}
					tabIndex={0}
					aria-label={t("folders.entries")}
				>
					{matches.slice(start, start + PAGE).map(render)}
				</ul>
			) : (
				<EmptyState title={t("folders.noMatches")} size="row" />
			)}
		</>
	);
}
