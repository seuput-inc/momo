/** The words `#tag`, `project:`, `type:` and `status:` narrow documents by, in the files filter and in ⌘K alike. */
import type { HomeNode } from "../../../shared/home-repo";
import { projectOf } from "./graph-model";
import { normalized } from "./wiki-links";

/** What a document is, by the folder the home repo keeps that kind in. */
export const DOCUMENT_KINDS = ["project", "decision", "lesson", "playbook", "skill", "reference"] as const;
export type DocumentKind = (typeof DOCUMENT_KINDS)[number];

/** Korean names people type for a kind. English ones are the kind itself and its folder (`lessons`). */
const KOREAN: Record<DocumentKind, string> = {
	project: "프로젝트",
	decision: "결정",
	lesson: "교훈",
	playbook: "플레이북",
	skill: "스킬",
	reference: "참고",
};

export const documentKind = (path: string): DocumentKind | null =>
	DOCUMENT_KINDS.find(kind => path.startsWith(`${kind}s/`)) ?? null;

export type FilterField = "tag" | "project" | "type" | "status";

export interface FilterToken {
	field: FilterField;
	value: string;
	/** The token as it stands in the query. */
	raw: string;
}

export interface DocumentFilter {
	tokens: FilterToken[];
	/** What is left to look for by name and text. */
	text: string;
}

const TOKEN = /^(?:#|(tag|project|type|status):)(.*)$/is;

/** A value with a space is written in quotes: `#"release notes"`. */
export function parseFilter(query: string): DocumentFilter {
	const tokens: FilterToken[] = [];
	const text: string[] = [];
	for (const [raw] of query.matchAll(/(?:[^\s"]|"[^"]*(?:"|$))+/g)) {
		const match = TOKEN.exec(raw);
		if (!match) {
			text.push(raw);
			continue;
		}
		const value = normalized((match[2] ?? "").replaceAll('"', ""));
		// `#` or `type:` alone is still being typed: it narrows nothing yet.
		if (value) tokens.push({ field: (match[1]?.toLowerCase() ?? "tag") as FilterField, value, raw });
	}
	return { tokens, text: text.join(" ") };
}

const matches: Record<FilterField, (node: HomeNode, value: string) => boolean> = {
	tag: (node, value) => node.tags.some(tag => normalized(tag).startsWith(value)),
	project: (node, value) =>
		[projectOf(node), ...node.appliesTo.map(scope => scope.replace(/^project\//, ""))].some(name =>
			normalized(name).startsWith(value),
		),
	type: (node, value) => {
		const kind = documentKind(node.path);
		return kind !== null && (`${kind}s`.startsWith(value) || KOREAN[kind].startsWith(value));
	},
	status: (node, value) => normalized(node.status).startsWith(value),
};

/** A document has one type and one status, so two of those mean either; every tag and project has to be there. */
export function matchesFilter(node: HomeNode, tokens: readonly FilterToken[]): boolean {
	return tokens.every(({ field, value }) =>
		field === "type" || field === "status"
			? tokens.some(other => other.field === field && matches[field](node, other.value))
			: matches[field](node, value),
	);
}

/** `query` with a token put in or taken out. */
export function toggleToken(query: string, raw: string): string {
	const wanted = parseFilter(raw).tokens[0];
	const { tokens } = parseFilter(query);
	const held = tokens.find(token => token.field === wanted?.field && token.value === wanted.value);
	if (held) return query.replace(held.raw, "").replace(/\s+/g, " ").trimStart();
	const text = query.trim();
	return `${text ? `${text} ` : ""}${raw} `;
}

const quoted = (value: string) => (/\s/.test(value) ? `"${value}"` : value);
export const tokenOf = (field: FilterField, value: string): string =>
	`${field === "tag" ? "#" : `${field}:`}${quoted(value)}`;

/** Every tag with how many documents carry it, most used first. */
export function tagCounts(nodes: readonly HomeNode[]): { tag: string; count: number }[] {
	const counts = new Map<string, number>();
	for (const { tags } of nodes) for (const tag of tags) counts.set(tag, (counts.get(tag) ?? 0) + 1);
	return [...counts]
		.map(([tag, count]) => ({ tag, count }))
		.sort((a, b) => b.count - a.count || a.tag.localeCompare(b.tag));
}

const SUGGESTED = { type: DOCUMENT_KINDS.length, project: 3, tag: 6 };

/** The chips under ⌘K: completions of a token being typed, else the common ones, and always what is on. */
export function filterSuggestions(nodes: readonly HomeNode[], query: string): FilterToken[] {
	const { tokens } = parseFilter(query);
	const typing = /(?:^|\s)(?:#|(tag|project|type):)([^\s"]*)$/i.exec(query);
	const field = typing && ((typing[1]?.toLowerCase() ?? "tag") as "tag" | "project" | "type");
	const typed = normalized(typing?.[2] ?? "");
	const kinds = new Set(nodes.map(node => documentKind(node.path)));
	const projects = new Map<string, number>();
	for (const node of nodes) {
		const name = projectOf(node);
		if (name) projects.set(name, (projects.get(name) ?? 0) + 1);
	}
	const values = {
		type: DOCUMENT_KINDS.filter(kind => kinds.has(kind)),
		project: [...projects].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([name]) => name),
		tag: tagCounts(nodes).map(({ tag }) => tag),
	};
	const fits = (kind: "tag" | "project" | "type", value: string) =>
		normalized(value).startsWith(typed) ||
		(kind === "type" && (`${value}s`.startsWith(typed) || KOREAN[value as DocumentKind].startsWith(typed)));
	const fields = field ? [field] : (["type", "project", "tag"] as const);
	// A token that names a value exactly is a held chip; a part of one is still being completed.
	const known = tokens.filter(token =>
		token.field === "status" ? true : values[token.field].some(value => normalized(value) === token.value),
	);
	const offered = fields.flatMap(kind =>
		values[kind]
			.filter(value => (field ? fits(kind, value) : true))
			.slice(0, field ? 12 : SUGGESTED[kind])
			.map(value => ({ field: kind, value: normalized(value), raw: tokenOf(kind, value) })),
	);
	// A chip keeps its place when it is pressed; one that is on but not offered comes first.
	const listed = new Set(offered.map(({ field: kind, value }) => `${kind}:${value}`));
	return [...known.filter(({ field: kind, value }) => !listed.has(`${kind}:${value}`)), ...offered];
}
