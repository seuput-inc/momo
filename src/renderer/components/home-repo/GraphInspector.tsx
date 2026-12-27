/** The picked page beside the picture: what it is, how it starts, what it is linked to and where to go from it. */
import { ArrowDownLeft, ArrowUpRight, CircleDot, FilePlus2, FileText, X } from "lucide-react";
import { type CSSProperties, useMemo } from "react";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { fill, useHomeWords } from "../../locales/home-repo";
import { Button, Chip, IconButton, ListRow } from "../common";
import { readFrontmatter } from "./frontmatter";
import type { GraphModel, GraphNode } from "./graph-model";
import { maySave } from "./home-actions";
import { useHomeRead, useHomeRevision } from "./use-home-read";

const NEIGHBOURS = 6;
const TAGS = 3;

/** A document's first words that are text: no heading, list mark, table or code, and links by their names. */
export function excerptOf(markdown: string): string {
	const body = markdown.slice(readFrontmatter(markdown).bodyStart).replace(/^(`{3,}|~{3,})[\s\S]*?^\1.*$/gm, "");
	const line = body
		.split("\n")
		.map(text => text.replace(/^\s*(?:[-*+>]|\d+\.)\s+(?:\[[ x]\]\s+)?/i, "").trim())
		.find(text => text && !/^(?:#|\||\[!|<|-{3,}$|={3,}$)/.test(text));
	return (line ?? "")
		.replace(/!?\[\[([^\]|]*)(?:\|([^\]]*))?\]\]/g, (_, name: string, shown?: string) => shown ?? name)
		.replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
		.replace(/[`*_~]{1,3}(\S(?:.*?\S)?)[`*_~]{1,3}/g, "$1");
}

export const TypeDot = ({ node }: { node: Pick<GraphNode, "kind" | "type"> }) => (
	<span
		aria-hidden
		className="omp-graph-dot"
		data-missing={node.kind === "missing" || undefined}
		style={{ "--dot": `var(--graph-${node.type})` } as CSSProperties}
	/>
);

export function GraphInspector({
	model,
	index,
	document,
	edges,
	typeName,
	onClose,
	onOpen,
	onFocus,
	onPick,
}: {
	model: GraphModel;
	index: number;
	/** The page in the index; none for one nobody wrote. */
	document: HomeNode | undefined;
	edges: readonly HomeEdge[];
	typeName: (node: GraphNode) => string;
	onClose: () => void;
	onOpen: (node: GraphNode) => void;
	/** Draws the graph around this page alone; absent when it already is. */
	onFocus?: () => void;
	onPick: (index: number) => void;
}) {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const node = model.nodes[index];
	const path = node?.path ?? null;
	const text = useHomeRead(path ? { op: "document" as const, path } : null, revision);
	const excerpt = useMemo(() => (text.data ? excerptOf(text.data.markdown) : ""), [text.data]);
	const counts = useMemo(() => {
		const pages = (ends: (string | null)[]) => new Set(ends).size;
		if (path === null) return { out: 0, in: new Set(model.near[index]).size };
		return {
			out: pages(
				edges.filter(edge => edge.source === path && edge.target !== path).map(e => e.target ?? e.rawTarget),
			),
			in: pages(edges.filter(edge => edge.target === path && edge.source !== path).map(e => e.source)),
		};
	}, [edges, path, model, index]);
	const near = useMemo(
		() =>
			[...new Set(model.near[index])].sort((a, b) => (model.nodes[b]?.degree ?? 0) - (model.nodes[a]?.degree ?? 0)),
		[model, index],
	);
	if (!node) return null;
	const missing = node.kind === "missing";
	return (
		<section
			aria-label={words.inspector}
			className="omp-graph-panel omp-graph-inspector"
			data-graph-inspector={node.id}
		>
			<div className="flex items-start gap-1 py-1.5 pr-1.5 pl-3">
				<h3 className="min-w-0 flex-1 pt-0.5 text-sc-md font-semibold break-words" title={path ?? undefined}>
					{node.title}
				</h3>
				<IconButton icon={<X />} label={words.closeInspector} onClick={onClose} size="sm" />
			</div>
			<div className="flex flex-col gap-2 px-3 pb-2.5">
				<div className="flex flex-wrap items-center gap-1">
					<Chip icon={<TypeDot node={node} />}>{typeName(node)}</Chip>
					{node.status && node.status !== "active" && <Chip>{node.status}</Chip>}
					{document?.tags.slice(0, TAGS).map(tag => (
						<Chip className="max-w-28" key={tag} tooltip={`#${tag}`}>
							#{tag}
						</Chip>
					))}
				</div>
				{(missing || excerpt) && (
					<p className="line-clamp-2 text-sc-sm text-(--sc-text-secondary)">
						{missing ? words.unwritten : excerpt}
					</p>
				)}
				<p className="flex gap-3 text-sc-xs text-(--sc-text-muted) tabular-nums">
					{!missing && (
						<span className="inline-flex items-center gap-1" data-graph-links-out={counts.out}>
							<ArrowUpRight aria-hidden className="size-(--sc-icon-sm)" />
							{words.linksOut} {counts.out}
						</span>
					)}
					<span className="inline-flex items-center gap-1" data-graph-links-in={counts.in}>
						<ArrowDownLeft aria-hidden className="size-(--sc-icon-sm)" />
						{words.linksIn} {counts.in}
					</span>
				</p>
				{(!missing || maySave()) && (
					<div className="flex gap-1.5">
						<Button
							data-graph-open
							icon={missing ? <FilePlus2 /> : <FileText />}
							onClick={() => onOpen(node)}
							size="sm"
							variant="primary"
						>
							{missing ? words.createDocument : words.openDocument}
						</Button>
						{!missing && onFocus && (
							<Button data-graph-focus icon={<CircleDot />} onClick={onFocus} size="sm">
								{words.focusHops}
							</Button>
						)}
					</div>
				)}
			</div>
			{near.length > 0 && (
				<ul aria-label={words.linkedPages} className="border-t border-(--sc-line) p-1" data-graph-near>
					{near.slice(0, NEIGHBOURS).map(at => {
						const other = model.nodes[at];
						return (
							other && (
								<li key={other.id}>
									<ListRow
										leading={<TypeDot node={other} />}
										meta={String(other.degree)}
										onClick={() => onPick(at)}
										size="sm"
										title={other.title}
										titleText={other.path ?? undefined}
									/>
								</li>
							)
						);
					})}
					{near.length > NEIGHBOURS && (
						<li className="px-2 py-1 text-sc-xs text-(--sc-text-muted)">
							{fill(words.blockedMore, { n: near.length - NEIGHBOURS })}
						</li>
					)}
				</ul>
			)}
		</section>
	);
}
