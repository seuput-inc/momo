/**
 * ⌘K on the home repo page finds documents: names first, then documents whose text matches. A leading `>` asks for the
 * ordinary commands instead. Documents never enter the palette's recent commands; the page keeps its own recents.
 */
import { useEffect, useMemo, useState } from "react";
import type { HomeNode } from "../../../shared/home-repo";
import type { CommandMenuItem } from "../../lib/command-registry";
import { useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { useUiStore } from "../../stores/ui";
import { rankDocuments } from "./home-tree";
import { useHomeRead, useHomeRevision } from "./use-home-read";

const LIMIT = 30;
/** Typing settles this long before the text of every document is searched. */
const SEARCH_DELAY_MS = 140;

export interface HomePalette {
	/** The documents to list; null while the person asks for commands with `>`. */
	documents: CommandMenuItem[] | null;
	/** What the commands are searched for, without the `>`. */
	query: string;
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
	const query = commands ? typed.trimStart().slice(1) : typed.trim();
	const [settled, setSettled] = useState("");
	useEffect(() => {
		const timer = setTimeout(() => setSettled(on && !commands ? query : ""), query ? SEARCH_DELAY_MS : 0);
		return () => clearTimeout(timer);
	}, [on, commands, query]);
	const found = useHomeRead(settled ? { op: "search" as const, query: settled, limit: LIMIT } : null, revision);
	const hits = settled === query ? found.data?.hits : undefined;
	const documents = useMemo(() => {
		if (!on || commands) return null;
		const byPath = new Map(nodes.map(node => [node.path, node]));
		const known = (paths: readonly string[]) => paths.flatMap(path => byPath.get(path) ?? []);
		const named = query ? rankDocuments(nodes, query, LIMIT) : [...known(recents), ...nodes];
		const listed = new Map<string, { node: HomeNode; heading?: string }>();
		for (const node of named) if (listed.size < LIMIT && !listed.has(node.path)) listed.set(node.path, { node });
		for (const { path, heading } of hits ?? []) {
			const node = byPath.get(path);
			if (node && !listed.has(path)) listed.set(path, { node, heading });
		}
		return [...listed.values()].map(
			({ node, heading }): CommandMenuItem => ({
				name: `home-document:${node.path}`,
				label: node.title,
				description: heading ? `${node.path} › ${heading}` : node.path,
				category: "other",
				affordance: { kind: "window", open: () => useHomeRepoStore.getState().open(node.path, heading) },
			}),
		);
	}, [on, commands, nodes, recents, query, hits]);
	return on ? { documents, query, placeholder: words.paletteSearch, empty: words.paletteEmpty } : null;
}
