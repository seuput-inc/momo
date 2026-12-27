/** Finds the documents that name the open one without linking to it, and writes the link into one of them. */
import { useEffect, useMemo, useState } from "react";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { homeError, readHome, useHomeRepoStore } from "../../stores/home-repo";
import { documentText } from "./document-cache";
import { findMentions, type Mention, type MentionTarget, mentionTarget, withLink } from "./mentions";
import { useHomeRevision } from "./use-home-read";

/** The page settles this long first: walking through documents asks for nothing. */
const SETTLE_MS = 250;
const NAMES = 6;
const HITS = 50;
const READERS = 4;
/** How often a link is tried again over another device's newer version of the document. */
const RETRIES = 3;

type Index = ReadonlyMap<string, string | null>;

export interface UnlinkedMention {
	source: HomeNode;
	mention: Mention;
	/** Mentions in the same document. */
	count: number;
}

async function search(
	binding: string,
	target: MentionTarget,
	nodes: ReadonlyMap<string, HomeNode>,
	linked: ReadonlySet<string>,
	index: Index,
	current: () => boolean,
): Promise<UnlinkedMention[]> {
	const candidates = new Set<string>();
	for (const name of target.names.slice(0, NAMES)) {
		const { hits } = await readHome({ op: "search", query: name, limit: HITS, binding });
		if (!current()) return [];
		for (const { path } of hits) candidates.add(path);
	}
	const queue = [...candidates].flatMap(path => {
		const node = nodes.get(path);
		const retired = node?.status === "archived" || node?.status === "superseded";
		return node && !retired && path !== target.path && !linked.has(path) ? [node] : [];
	});
	const found: UnlinkedMention[] = [];
	const reader = async () => {
		for (let node = queue.shift(); node && current(); node = queue.shift()) {
			// A document that is gone or cannot be read has nothing to link.
			const text = await documentText(binding, node).catch(() => null);
			if (text === null || !current()) continue;
			const mentions = findMentions(text, node.path, target, index);
			const [mention] = mentions;
			if (mention) found.push({ source: node, mention, count: mentions.length });
		}
	};
	await Promise.all(Array.from({ length: READERS }, reader));
	return found.sort((a, b) => b.count - a.count || a.source.title.localeCompare(b.source.title));
}

/** `backlinks` is null until they are read: a document that links here already is listed there, not here. */
export function useMentions(
	node: HomeNode | undefined,
	markdown: string | undefined,
	backlinks: readonly HomeEdge[] | null,
	nodes: readonly HomeNode[],
	index: Index,
) {
	const binding = useHomeRepoStore(state => state.snapshot?.binding);
	const revision = useHomeRevision();
	const target = useMemo(
		() => (node && markdown !== undefined ? mentionTarget(node, markdown, index) : null),
		[node, markdown, index],
	);
	const [answer, setAnswer] = useState<{ path: string; items: UnlinkedMention[]; error: unknown } | null>(null);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new revision looks again.
	useEffect(() => {
		if (!binding || !target || backlinks === null) return;
		let asked = true;
		const timer = setTimeout(() => {
			const byPath = new Map(nodes.map(item => [item.path, item]));
			const linked = new Set(backlinks.map(edge => edge.source));
			search(binding, target, byPath, linked, index, () => asked).then(
				items => asked && setAnswer({ path: target.path, items, error: null }),
				(error: unknown) => asked && setAnswer({ path: target.path, items: [], error }),
			);
		}, SETTLE_MS);
		return () => {
			asked = false;
			clearTimeout(timer);
		};
	}, [binding, revision, target, backlinks, nodes, index]);
	const mine = answer?.path === node?.path ? answer : null;
	return { target, items: mine?.items ?? null, error: mine?.error ?? null };
}

/**
 * Writes the link into `source` over the version it reads, so nobody's newer text is lost: a save that meets another
 * version reads again and looks for the mention there. False when the mention is gone.
 */
export async function linkMention(source: string, target: MentionTarget, index: Index): Promise<boolean> {
	const { snapshot, drafts, saving, clash, edit, save, refresh } = useHomeRepoStore.getState();
	const binding = snapshot?.binding;
	if (!binding) throw new Error("not_connected");
	const draft = drafts[source];
	if (draft) {
		// Typed text waits there: the link joins it and is saved with it.
		if (saving[source] || clash?.path === source) throw new Error("revision_conflict");
		const [mention] = findMentions(draft.text, source, target, index);
		if (!mention) return false;
		edit(source, withLink(draft.text, mention));
		if (await save(source)) return true;
		throw useHomeRepoStore.getState().saveFailure?.error ?? new Error("revision_conflict");
	}
	for (let attempt = 1; ; attempt++) {
		const { blob, markdown } = await readHome({ op: "document", path: source, binding });
		const [mention] = findMentions(markdown, source, target, index);
		if (!mention) return false;
		try {
			const reply = await window.omp.homeRepo.save({
				opId: crypto.randomUUID(),
				binding,
				path: source,
				expectedBlob: blob,
				markdown: withLink(markdown, mention),
			});
			// A file refusal comes as data. Its code is enough here: this text was in the repository already.
			if ("error" in reply) throw new Error(reply.error);
			void refresh();
			return true;
		} catch (error) {
			if (homeError(error) !== "revision_conflict" || attempt === RETRIES) throw error;
		}
	}
}
