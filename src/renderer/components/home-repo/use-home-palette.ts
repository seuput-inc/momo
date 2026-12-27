/**
 * ⌘K on the home repo page finds documents: names first, then documents whose text matches, among the ones that `#tag`,
 * `project:`, `type:` and `status:` leave. A leading `>` asks for the ordinary commands instead. Documents never enter the palette's recent commands; the page keeps its own recents.
 */
import { useEffect, useMemo, useState } from "react";
import type { HomeNode } from "../../../shared/home-repo";
import type { CommandMenuItem } from "../../lib/command-registry";
import { useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { useUiStore } from "../../stores/ui";
import { matchesFilter, parseFilter } from "./document-filter";
import { rankDocuments } from "./home-tree";
import { useHomeRead, useHomeRevision } from "./use-home-read";

const LIMIT = 30;
/** What the text search is asked for when a filter drops some of its hits. */
const FILTERED_LIMIT = 50;
/** Typing settles this long before the text of every document is searched. */
const SEARCH_DELAY_MS = 140;

const ITEM = "home-document:";

export interface HomePalette {
	/** The documents to list; null while the person asks for commands with `>`. */
	documents: CommandMenuItem[] | null;
	/** What is searched for, without the `>` or the filters. */
	query: string;
	/** Every document, for the filters to offer. */
	nodes: readonly HomeNode[];
	/** The document a listed row opens, and what the search matched in its text. */
	lookOf: (item: CommandMenuItem | undefined) => { path: string; found?: string } | null;
	placeholder: string;
	empty: string;
}

export function useHomePalette(open: boolean, typed: string): HomePalette | null {
	const words = useHomeWords();
	const here = useUiStore(state => state.destination === "home");
	const connected = useHomeRepoStore(state => state.phase === "connected");
	const nodes = useHomeRepoStore(state => state.nodes);
	const recents = useHomeRepoStore(state => state.marks.recents);
	const revision = useHomeRevision();
	const on = open && here && connected;
	const commands = typed.trimStart().startsWith(">");
	const filter = useMemo(() => parseFilter(commands ? "" : typed), [commands, typed]);
	const query = commands ? typed.trimStart().slice(1) : filter.text;
	const [settled, setSettled] = useState("");
	useEffect(() => {
		const timer = setTimeout(() => setSettled(on && !commands ? query : ""), query ? SEARCH_DELAY_MS : 0);
		return () => clearTimeout(timer);
	}, [on, commands, query]);
	const found = useHomeRead(
		settled
			? { op: "search" as const, query: settled, limit: filter.tokens.length > 0 ? FILTERED_LIMIT : LIMIT }
			: null,
		revision,
	);
	const hits = settled === query ? found.data?.hits : undefined;
	const documents = useMemo(() => {
		if (!on || commands) return null;
		const left = filter.tokens.length > 0 ? nodes.filter(node => matchesFilter(node, filter.tokens)) : nodes;
		const byPath = new Map(left.map(node => [node.path, node]));
		const known = (paths: readonly string[]) => paths.flatMap(path => byPath.get(path) ?? []);
		const named = query ? rankDocuments(left, query, LIMIT) : [...known(recents), ...left];
		const listed = new Map<string, { node: HomeNode; heading?: string }>();
		for (const node of named) if (listed.size < LIMIT && !listed.has(node.path)) listed.set(node.path, { node });
		for (const { path, heading } of hits ?? []) {
			const node = byPath.get(path);
			if (node && !listed.has(path)) listed.set(path, { node, heading });
		}
		return [...listed.values()].map(
			({ node, heading }): CommandMenuItem => ({
				name: `${ITEM}${node.path}`,
				label: node.title,
				description: heading ? `${node.path} › ${heading}` : node.path,
				category: "other",
				affordance: { kind: "window", open: () => useHomeRepoStore.getState().open(node.path, heading) },
			}),
		);
	}, [on, commands, nodes, recents, filter, query, hits]);
	if (!on) return null;
	const lookOf: HomePalette["lookOf"] = item => {
		if (!item?.name.startsWith(ITEM)) return null;
		const path = item.name.slice(ITEM.length);
		return { path, found: hits?.find(hit => hit.path === path)?.excerpt };
	};
	return { documents, query, nodes, lookOf, placeholder: words.paletteSearch, empty: words.paletteEmpty };
}
