/**
 * The JSON tree itself (`JsonTree.tsx` loads it on first use): its own chunk with the shared TreeView, so neither is on
 * the paired phone's first screen (scripts/check-main-bundle.ts).
 */
import { useMemo, useState } from "react";
import { asRecord } from "../../../lib/wire-value";
import { type TreeNode, TreeView } from "../../common";
import {
	JSON_TREE_MAX_DEPTH,
	JSON_TREE_MAX_ROWS,
	JSON_TREE_OPEN_DEPTH,
	JSON_TREE_SCALAR_CHARS,
	type JsonTreeProps,
} from "./JsonTree";

const HIDDEN_ROOT_KEYS: Record<string, true> = { i: true, __partialJson: true };

function valueText(value: unknown): string {
	if (Array.isArray(value)) return `[${value.length}]`;
	const record = asRecord(value);
	if (record) return `{${Object.keys(record).length}}`;
	if (typeof value === "string") {
		return `"${value.length > JSON_TREE_SCALAR_CHARS ? `${value.slice(0, JSON_TREE_SCALAR_CHARS)}…` : value}"`;
	}
	return String(value);
}

function Label({ name, value, text }: { name: string | undefined; value: unknown; text?: string }) {
	const tone =
		text !== undefined || Array.isArray(value) || asRecord(value) || value == null
			? "text-[var(--sc-text-subtle)]"
			: typeof value === "string"
				? "text-[var(--sc-success)]"
				: "text-[var(--sc-accent)]";
	return (
		<span className="font-mono">
			{name !== undefined && <span className="text-[var(--sc-text-subtle)]">{name}: </span>}
			<span className={tone}>{text ?? valueText(value)}</span>
		</span>
	);
}

interface Built {
	nodes: TreeNode[];
	open: Set<string>;
	truncated: boolean;
}

function buildTree(root: unknown, hideRootKeys: boolean, openDepth: number): Built {
	const open = new Set<string>();
	let rows = 0;
	let truncated = false;
	const visit = (name: string | undefined, value: unknown, id: string, depth: number): TreeNode | null => {
		if (rows >= JSON_TREE_MAX_ROWS) {
			truncated = true;
			return null;
		}
		rows++;
		const record = asRecord(value);
		const container = Array.isArray(value) || record !== undefined;
		if (!container || depth >= JSON_TREE_MAX_DEPTH) {
			// A multiline string keeps its lines as continuation rows (stock `multilineStrings`).
			if (typeof value === "string" && value.includes("\n")) {
				const lines = value.split("\n");
				const children: TreeNode[] = [];
				for (const [index, line] of lines.entries()) {
					if (rows >= JSON_TREE_MAX_ROWS) {
						truncated = true;
						break;
					}
					rows++;
					children.push({
						id: `${id}.${index}`,
						label: <span className="font-mono text-[var(--sc-success)]">{line || " "}</span>,
					});
				}
				if (depth < openDepth) open.add(id);
				return { id, label: <Label name={name} value={value} text={`"…" (${lines.length})`} />, children };
			}
			return { id, label: <Label name={name} value={value} /> };
		}
		const entries: [string, unknown][] = record
			? Object.entries(record).filter(([key]) => !(depth === 0 && hideRootKeys && HIDDEN_ROOT_KEYS[key]))
			: (value as unknown[]).map((item, index) => [String(index), item]);
		const children: TreeNode[] = [];
		for (const [key, item] of entries) {
			const child = visit(key, item, `${id}.${key}`, depth + 1);
			if (!child) break;
			children.push(child);
		}
		if (depth < openDepth) open.add(id);
		return { id, label: <Label name={name} value={value} />, children };
	};
	const top = visit(undefined, root, "$", 0);
	// The root container is implicit: its children are the top rows; a scalar root is one row.
	const nodes = top?.children ?? (top ? [top] : []);
	return { nodes, open, truncated };
}

export function JsonTreeView({ value, hideRootKeys = true, label, openDepth = JSON_TREE_OPEN_DEPTH }: JsonTreeProps) {
	const built = useMemo(() => buildTree(value, hideRootKeys, openDepth), [value, hideRootKeys, openDepth]);
	const [expanded, setExpanded] = useState(built.open);
	return (
		<div aria-label={label} className="rounded bg-[var(--sc-surface-elevated)] text-omp-sm" role="group">
			<TreeView
				className="max-h-72 overflow-auto"
				expanded={expanded}
				nodes={built.nodes}
				onExpandedChange={setExpanded}
			/>
			{built.truncated && <div className="px-2 pb-1 font-mono text-[var(--sc-text-subtle)]">…</div>}
		</div>
	);
}
