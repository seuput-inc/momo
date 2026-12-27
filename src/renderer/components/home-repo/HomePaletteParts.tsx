/** ⌘K on the home repo page: the chips that narrow the list, and a look at the row Enter would open. */
import type { HomeNode } from "../../../shared/home-repo";
import { useHomeWords } from "../../locales/home-repo";
import { Chip } from "../common";
import "../../styles/home-repo-editor.css";
import { DocumentPeek, kindLabel } from "./DocumentPeek";
import { type DocumentKind, filterSuggestions, parseFilter, toggleToken } from "./document-filter";

export function PaletteFilters({
	nodes,
	query,
	onQuery,
}: {
	nodes: readonly HomeNode[];
	query: string;
	onQuery: (query: string) => void;
}) {
	const words = useHomeWords();
	const held = new Set(parseFilter(query).tokens.map(({ field, value }) => `${field}:${value}`));
	const chips = filterSuggestions(nodes, query);
	if (chips.length === 0) return null;
	return (
		<fieldset aria-label={words.filters} className="omp-home-filters" data-home-filters>
			{chips.map(({ field, value, raw }) => (
				<Chip
					data-home-filter={`${field}:${value}`}
					key={`${field}:${value}`}
					onPressedChange={() => onQuery(completed(query, raw))}
					pressed={held.has(`${field}:${value}`)}
				>
					{field === "type"
						? kindLabel(words, value as DocumentKind)
						: field === "tag"
							? `#${value}`
							: field === "status"
								? raw
								: value}
				</Chip>
			))}
		</fieldset>
	);
}

/** A chip takes the place of the token still being typed (`#검` → `#검색`), else it is put in or taken out. */
function completed(query: string, raw: string): string {
	const typing = /(^|\s)(#|(?:tag|project|type):)([^\s"]*)$/i.exec(query);
	const [wanted] = parseFilter(raw).tokens;
	const [token] = typing ? parseFilter(typing[0]).tokens : [];
	const whole = token !== undefined && token.field === wanted?.field && token.value === wanted.value;
	if (!typing || whole) return toggleToken(query, raw);
	return toggleToken(query.slice(0, typing.index), raw);
}

export function PalettePreview({ path, found }: { path: string; found?: string }) {
	return (
		<div className="omp-home-palette-preview" data-home-palette-preview>
			<DocumentPeek compact found={found} path={path} />
		</div>
	);
}
