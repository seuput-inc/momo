/**
 * Documents read for a look (a link's hover, a palette row, a mention): one read per version however often it is asked
 * for. The document list names each version (`blob`), so a cached text is never older than the list.
 */
import { useEffect, useMemo, useState } from "react";
import type { HomeNode } from "../../../shared/home-repo";
import { LruCache } from "../../lib/lru-cache";
import { readHome, useHomeRepoStore } from "../../stores/home-repo";

interface Entry<T> {
	promise: Promise<T>;
	value?: T;
}

/** 256 KiB a document at most: this many characters of them stay. */
const TEXT_BUDGET = 4_000_000;
const texts = new LruCache<Entry<string>>(200, TEXT_BUDGET);
const dates = new LruCache<Entry<number | null>>(200);

function once<T>(cache: LruCache<Entry<T>>, key: string, load: () => Promise<T>, weight: (value: T) => number) {
	const known = cache.get(key);
	if (known) return known;
	const entry: Entry<T> = { promise: load() };
	entry.promise.then(
		value => {
			entry.value = value;
			if (cache.get(key) === entry) cache.set(key, entry, weight(value));
		},
		// A failed read is asked again next time.
		() => cache.get(key) === entry && cache.delete(key),
	);
	cache.set(key, entry);
	return entry;
}

const keyOf = (binding: string, { path, blob }: Pick<HomeNode, "path" | "blob">) => `${binding}\n${path}\n${blob}`;

function textEntry(binding: string, node: Pick<HomeNode, "path" | "blob">): Entry<string> {
	return once(
		texts,
		keyOf(binding, node),
		async () => (await readHome({ op: "document", path: node.path, binding })).markdown,
		text => text.length,
	);
}

export const documentText = (binding: string, node: Pick<HomeNode, "path" | "blob">): Promise<string> =>
	textEntry(binding, node).promise;

/** When the last commit changed the document; null when none did yet. */
function dateEntry(binding: string, node: HomeNode): Entry<number | null> {
	return once(
		dates,
		keyOf(binding, node),
		async () => (await readHome({ op: "history", path: node.path, limit: 1, binding })).commits[0]?.timestamp ?? null,
		() => 1,
	);
}

function useEntry<T>(entry: Entry<T> | null): { data: T | undefined; failed: boolean } {
	const [settled, setSettled] = useState<{ entry: Entry<T>; failed: boolean } | null>(null);
	useEffect(() => {
		if (!entry) return;
		let current = true;
		const settle = (failed: boolean) => current && setSettled({ entry, failed });
		entry.promise.then(
			() => settle(false),
			() => settle(true),
		);
		return () => {
			current = false;
		};
	}, [entry]);
	return { data: entry?.value, failed: settled?.entry === entry && settled?.failed === true };
}

/** What a look at a document shows; a version read before is there on the first render. `dated` asks for its last commit too. */
export function useDocumentLook(node: HomeNode | undefined, dated: boolean) {
	const binding = useHomeRepoStore(state => state.snapshot?.binding);
	const key = binding && node ? keyOf(binding, node) : null;
	// biome-ignore lint/correctness/useExhaustiveDependencies: the key names the version; a list read again keeps it.
	const entries = useMemo(
		() =>
			binding && node ? { text: textEntry(binding, node), date: dated ? dateEntry(binding, node) : null } : null,
		[key, dated],
	);
	const text = useEntry(entries?.text ?? null);
	const date = useEntry(entries?.date ?? null);
	return { text: text.data, failed: text.failed, date: date.data ?? null };
}
