/** The document list as folders, and what the filter and the quick switcher find in it. */
import type { HomeNode } from "../../../shared/home-repo";
import { rankQuickOpen } from "../../lib/quick-open";
import { normalized } from "./wiki-links";

export interface HomeFolder {
	path: string;
	name: string;
	folders: HomeFolder[];
	documents: HomeNode[];
}

/** The folders a home repo is made of, in the order they are read; any other folder follows by name. */
const FOLDER_ORDER = ["projects", "decisions", "lessons", "playbooks", "skills"];
const folderRank = (name: string) => (FOLDER_ORDER.includes(name) ? FOLDER_ORDER.indexOf(name) : FOLDER_ORDER.length);

export function folderTree(nodes: readonly HomeNode[]): HomeFolder {
	const root: HomeFolder = { path: "", name: "", folders: [], documents: [] };
	const known = new Map([["", root]]);
	const folder = (path: string): HomeFolder => {
		const found = known.get(path);
		if (found) return found;
		const slash = path.lastIndexOf("/");
		const made: HomeFolder = { path, name: path.slice(slash + 1), folders: [], documents: [] };
		known.set(path, made);
		folder(slash < 0 ? "" : path.slice(0, slash)).folders.push(made);
		return made;
	};
	for (const node of nodes) folder(node.path.slice(0, Math.max(0, node.path.lastIndexOf("/")))).documents.push(node);
	root.folders.sort((a, b) => folderRank(a.name) - folderRank(b.name) || a.name.localeCompare(b.name));
	return root;
}

/** The folders above a document, outermost first. */
export const foldersOf = (path: string): string[] =>
	path
		.split("/")
		.slice(0, -1)
		.map((_, index, parts) => parts.slice(0, index + 1).join("/"));

/** Every word is in the title, the path or a tag; `tag:x` and `status:x` match that field alone. */
export function filterDocuments(nodes: readonly HomeNode[], query: string): HomeNode[] {
	const words = normalized(query).split(/\s+/).filter(Boolean);
	if (words.length === 0) return [...nodes];
	return nodes.filter(node => {
		const tags = node.tags.map(normalized);
		return words.every(word => {
			if (word.startsWith("tag:") || word.startsWith("#")) {
				const tag = word.replace(/^(?:tag:|#)/, "");
				return tags.some(item => item.startsWith(tag));
			}
			if (word.startsWith("status:")) return normalized(node.status).startsWith(word.slice(7));
			return (
				normalized(node.title).includes(word) ||
				normalized(node.path).includes(word) ||
				tags.some(item => item.includes(word))
			);
		});
	});
}

/** Documents for a typed name: titles as the person sees them, then paths by the quick open ranking. */
export function rankDocuments(nodes: readonly HomeNode[], query: string, limit: number): HomeNode[] {
	const needle = normalized(query);
	if (!needle) return nodes.slice(0, limit);
	const title = (node: HomeNode) => normalized(node.title);
	const ranked = [
		...nodes.filter(node => title(node).startsWith(needle)),
		...nodes.filter(node => !title(node).startsWith(needle) && title(node).includes(needle)),
	];
	const byPath = new Map(nodes.map(node => [node.path, node]));
	const seen = new Set(ranked.map(node => node.path));
	for (const path of rankQuickOpen([...byPath.keys()], query, limit)) {
		const node = byPath.get(path);
		if (node && !seen.has(path)) ranked.push(node);
	}
	return ranked.slice(0, limit);
}

/** A free path for a new document in `folder`; null when the name has no usable character. */
export function newDocumentPath(folder: string, name: string, nodes: readonly HomeNode[]): string | null {
	const clean = name
		.trim()
		.replace(/\.md$/i, "")
		.split("/")
		.map(part =>
			part
				.trim()
				.replace(/[\\:*?"<>|#^[\]\p{Cc}]/gu, "")
				.replace(/^\.+/, ""),
		)
		.filter(Boolean)
		.join("/");
	if (!clean) return null;
	const taken = new Set(nodes.map(node => normalized(node.path)));
	const stem = folder ? `${folder}/${clean}` : clean;
	for (let copy = 1; ; copy++) {
		const path = `${stem}${copy > 1 ? ` ${copy}` : ""}.md`;
		if (!taken.has(normalized(path))) return path;
	}
}
