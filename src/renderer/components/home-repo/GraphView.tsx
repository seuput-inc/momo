/**
 * The knowledge graph page: whole or around one document, what it shows, a search, the picked page's inspector, and the
 * same graph as a list. The picture itself is GraphCanvas.
 */
import { CircleDashed, List, Sparkles, Waypoints } from "lucide-react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import type { HomeRead } from "../../../shared/home-repo";
import { useShellMode } from "../../hooks/use-shell-mode";
import { isImeKeyEvent } from "../../lib/ime";
import { fill, useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import {
	Button,
	Chip,
	EmptyState,
	IconButton,
	InlineNotice,
	ListRow,
	SearchField,
	SegmentedChoice,
	Select,
} from "../common";
import { GraphCanvas, type GraphCanvasHandle } from "./GraphCanvas";
import { GraphInspector, TypeDot } from "./GraphInspector";
import { GraphSettingsButton } from "./GraphSettingsButton";
import type { GraphLayoutMode } from "./graph-layout";
import {
	DOCUMENT_TYPES,
	type DocumentType,
	type GraphModel,
	type GraphNode,
	graphClusters,
	graphModel,
	projectName,
} from "./graph-model";
import { showsMinimap, useGraphSettings } from "./graph-settings";
import { errorText, maySave } from "./home-actions";
import { filterDocuments, rankDocuments } from "./home-tree";
import { Rows } from "./Rows";
import { useHomeRead, useHomeRevision } from "./use-home-read";
import { useRecentLearning } from "./use-recent-learning";
import { normalized } from "./wiki-links";

const NODE_LIMIT = 5000;
const LIST_LIMIT = 300;
type Scope = "all" | "local";
type Highlight = "recent" | "gaps";

export function GraphView({
	leading,
	scope,
	onScope,
	onMissing,
}: {
	leading: ReactNode;
	scope: Scope;
	onScope: (scope: Scope) => void;
	onMissing: (name: string) => void;
}) {
	const words = useHomeWords();
	const phone = useShellMode() === "phone";
	const openPath = useHomeRepoStore(state => state.path);
	const nodes = useHomeRepoStore(state => state.nodes);
	const revision = useHomeRevision();
	const [settings, setSettings] = useGraphSettings();
	const [hops, setHops] = useState<1 | 2>(1);
	/** The page the graph was narrowed to from here, when it is not the open one. */
	const [around, setAround] = useState<string | null>(null);
	const [project, setProject] = useState("");
	const [tag, setTag] = useState("");
	const [status, setStatus] = useState("");
	const [types, setTypes] = useState<ReadonlySet<DocumentType>>(new Set());
	const [highlight, setHighlight] = useState<Highlight | null>(null);
	const [query, setQuery] = useState("");
	const [match, setMatch] = useState(-1);
	const [picked, setPicked] = useState<string | null>(null);
	const [listed, setListed] = useState(false);
	const canvas = useRef<GraphCanvasHandle>(null);
	const search = useRef<HTMLInputElement>(null);
	const path = around ?? openPath;
	const local = scope === "local" && path !== null;
	const request: Extract<HomeRead, { op: "graph" }> = {
		op: "graph",
		limit: NODE_LIMIT,
		...(local ? { path, hops } : {}),
		...(project ? { project } : {}),
		...(tag ? { tag } : {}),
		...(status ? { status } : {}),
	};
	const graph = useHomeRead(request, revision);
	const orphans = settings.orphans || local;
	const missing = settings.missing || highlight === "gaps";
	const model = useMemo(
		() => graph.data && graphModel(graph.data.nodes, graph.data.edges, { orphans, missing }),
		[graph.data, orphans, missing],
	);
	// Around one document its project says nothing: the clusters are the whole graph's.
	const clusters = useMemo(
		() => (model && !local ? graphClusters(model, words.noProject) : null),
		[model, local, words],
	);
	const choices = useMemo(() => {
		const sorted = (values: Iterable<string>) =>
			[...new Set(values)].filter(Boolean).sort((a, b) => a.localeCompare(b));
		return {
			projects: sorted(nodes.flatMap(node => node.appliesTo.map(item => projectName(item)))),
			tags: sorted(nodes.flatMap(node => node.tags)),
			statuses: sorted(nodes.map(node => node.status)),
		};
	}, [nodes]);
	const typeCounts = useMemo(() => {
		const counts = new Map<DocumentType, number>();
		for (const node of model?.nodes ?? [])
			if (node.kind === "document") counts.set(node.type, (counts.get(node.type) ?? 0) + 1);
		return DOCUMENT_TYPES.flatMap(type => (counts.has(type) ? [{ type, count: counts.get(type) ?? 0 }] : []));
	}, [model]);

	/** The found nodes, best first; null without a search. */
	const found = useMemo(() => {
		if (!model || !graph.data || !query.trim()) return null;
		const matching = filterDocuments(graph.data.nodes, query);
		const at = new Map(model.nodes.map((node, index) => [node.id, index]));
		const needle = normalized(query.trim());
		return [
			...new Set([
				...[...rankDocuments(matching, query, matching.length), ...matching].map(node => at.get(node.path) ?? -1),
				...model.nodes.flatMap((node, index) =>
					node.kind === "missing" && normalized(node.title).includes(needle) ? [index] : [],
				),
			]),
		].filter(index => index >= 0);
	}, [model, graph.data, query]);
	const recent = useRecentLearning(highlight === "recent");
	const marked = useMemo(() => {
		if (!model || !highlight || (highlight === "recent" && !recent)) return null;
		return new Set(
			model.nodes.flatMap((node, index) =>
				(highlight === "gaps" ? node.kind === "missing" : recent?.has(node.path ?? "")) ? [index] : [],
			),
		);
	}, [model, highlight, recent]);
	const lit = useMemo(() => {
		if (!model || (!found && types.size === 0)) return null;
		const matching = found && new Set(found);
		return new Set(
			model.nodes.flatMap((node, index) =>
				(!matching || matching.has(index)) &&
				(types.size === 0 || (node.kind === "document" && types.has(node.type)))
					? [index]
					: [],
			),
		);
	}, [model, found, types]);

	const selected = useMemo(
		() => (model && picked !== null ? model.nodes.findIndex(node => node.id === picked) : -1),
		[model, picked],
	);
	const typeName = (node: GraphNode) => (node.kind === "missing" ? words.missing : words.types[node.type]);
	const open = (node: GraphNode) => {
		if (node.path) useHomeRepoStore.getState().open(node.path);
		else if (maySave()) onMissing(node.title);
	};
	const show = (index: number) => {
		setPicked(model?.nodes[index]?.id ?? null);
		canvas.current?.show(index);
	};
	const step = (by: 1 | -1) => {
		if (!found?.length) return;
		const next = match < 0 && by < 0 ? found.length - 1 : (match + by + found.length) % found.length;
		setMatch(next);
		show(found[next] ?? 0);
	};
	const narrow = (to: string | null) => {
		setAround(to);
		if (to) setHops(2);
		onScope(to ? "local" : "all");
	};

	// `/` goes to the search from anywhere on the page but a field or a layer over it.
	useEffect(() => {
		const onKey = (event: KeyboardEvent) => {
			const from = event.target instanceof Element ? event.target : null;
			if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey || isImeKeyEvent(event)) return;
			if (from?.closest('input, textarea, select, [contenteditable="true"], [role="dialog"]') || !search.current)
				return;
			event.preventDefault();
			search.current.focus();
			search.current.select();
		};
		document.addEventListener("keydown", onKey);
		return () => document.removeEventListener("keydown", onKey);
	}, []);

	const select = (label: string, any: string, value: string, values: string[], onChange: (value: string) => void) =>
		values.length > 0 && (
			<Select
				aria-label={label}
				controlSize="sm"
				onChange={event => onChange(event.target.value)}
				options={[{ value: "", label: any }, ...values.map(item => ({ value: item, label: item }))]}
				value={value}
			/>
		);
	const highlighter = (value: Highlight, label: string, icon: ReactNode) => (
		<IconButton
			data-graph-highlight={value}
			icon={icon}
			label={label}
			onClick={() => setHighlight(highlight === value ? null : value)}
			pressed={highlight === value}
			pressedTone="accent"
			size="sm"
		/>
	);
	const nothing =
		marked?.size === 0 && (highlight === "recent" ? words.noRecent : highlight === "gaps" ? words.noGaps : null);
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-home-graph={scope}>
			<div className="omp-home-graph-bar">
				{leading}
				<SegmentedChoice<Scope>
					aria-label={words.graphScope}
					fit="content"
					onChange={next => {
						setAround(null);
						onScope(next);
					}}
					optionAttr="data-graph-scope"
					options={[
						{ value: "all", label: words.graphAll },
						{ value: "local", label: words.graphLocal, disabled: path === null },
					]}
					value={scope}
				/>
				{local && around && (
					<Chip
						className="max-w-44"
						data-graph-around={around}
						onRemove={() => narrow(null)}
						removeLabel={words.leaveFocus}
					>
						{nodes.find(node => node.path === around)?.title ?? around}
					</Chip>
				)}
				{local && (
					<SegmentedChoice<"1" | "2">
						aria-label={words.hops}
						fit="content"
						onChange={value => setHops(value === "1" ? 1 : 2)}
						optionAttr="data-graph-hops"
						options={[
							{ value: "1", label: fill(words.hop, { n: 1 }) },
							{ value: "2", label: fill(words.hop, { n: 2 }) },
						]}
						value={hops === 1 ? "1" : "2"}
					/>
				)}
				<div className="omp-graph-search">
					<SearchField
						controlSize="sm"
						data-graph-search
						label={words.graphFind}
						onKeyDown={event => {
							if (isImeKeyEvent(event)) return;
							if (event.key === "Enter") {
								event.preventDefault();
								step(event.shiftKey ? -1 : 1);
							}
						}}
						onValueChange={next => {
							setQuery(next);
							setMatch(-1);
						}}
						placeholder={words.filterShort}
						ref={search}
						shortcut={phone ? undefined : "/"}
						value={query}
					/>
				</div>
				{found && (
					<span
						className="text-sc-xs tabular-nums text-(--sc-text-muted)"
						data-graph-matches={found.length}
						role="status"
					>
						{/* Another filter may leave fewer than the search had stepped through. */}
						{found.length === 0
							? words.graphEmpty
							: fill(words.graphMatches, { at: match < 0 ? 0 : (match % found.length) + 1, n: found.length })}
					</span>
				)}
				{select(words.project, words.anyProject, project, choices.projects, setProject)}
				{select(words.tag, words.anyTag, tag, choices.tags, setTag)}
				{select(words.status, words.anyStatus, status, choices.statuses, setStatus)}
				<span className="ml-auto" />
				{!listed && (
					<SegmentedChoice<GraphLayoutMode>
						aria-label={words.graphLayout}
						fit="content"
						onChange={layout => setSettings({ layout })}
						optionAttr="data-graph-mode"
						options={[
							{ value: "force", label: words.layoutForce },
							{ value: "radial", label: words.layoutRadial },
							{ value: "cluster", label: words.layoutCluster },
						]}
						value={settings.layout}
					/>
				)}
				{highlighter("recent", words.recentLearning, <Sparkles />)}
				{highlighter("gaps", words.gapsShown, <CircleDashed />)}
				<GraphSettingsButton
					local={local}
					minimap={showsMinimap(settings, model?.nodes.length ?? 0, phone)}
					onChange={setSettings}
					settings={settings}
				/>
				<IconButton
					className="omp-home-graph-list"
					data-graph-list
					icon={listed ? <Waypoints /> : <List />}
					label={listed ? words.asGraph : words.asList}
					onClick={() => setListed(!listed)}
					size="sm"
				/>
			</div>
			{graph.data?.truncated && <p className="px-3 text-sc-xs text-(--sc-warning)">{words.graphPartial}</p>}
			{graph.error !== null && (
				<InlineNotice
					action={
						<Button onClick={graph.retry} size="sm">
							{words.retry}
						</Button>
					}
					className="px-3"
					title={errorText(words, graph.error, words.readFailed)}
					tone="warning"
				/>
			)}
			{!model && graph.error === null && (
				<div className="p-3">
					<Rows count={6} />
				</div>
			)}
			{model?.nodes.length === 0 && <EmptyState icon={<Waypoints />} size="sm" title={words.graphEmpty} />}
			{model && model.nodes.length > 0 && listed && (
				<GraphList lit={intersect(lit, marked)} model={model} onOpen={open} typeName={typeName} />
			)}
			{model && model.nodes.length > 0 && !listed && (
				<div className="relative min-h-0 flex-1" data-graph-picked={selected >= 0 ? "" : undefined}>
					<GraphCanvas
						clusters={clusters}
						covered={selected >= 0}
						currentPath={openPath}
						marked={marked}
						model={model}
						onOpen={open}
						onSelect={index => setPicked(model.nodes[index]?.id ?? null)}
						phone={phone}
						picked={lit}
						ref={canvas}
						selected={selected}
						settings={settings}
						typeName={typeName}
					/>
					{nothing && (
						<p className="omp-graph-panel omp-graph-note" role="status">
							{nothing}
						</p>
					)}
					{selected >= 0 && (
						<GraphInspector
							document={graph.data?.nodes.find(node => node.path === picked)}
							edges={graph.data?.edges ?? []}
							index={selected}
							model={model}
							onClose={() => setPicked(null)}
							onFocus={local && path === picked && hops === 2 ? undefined : () => narrow(picked)}
							onOpen={open}
							onPick={show}
							typeName={typeName}
						/>
					)}
					<fieldset aria-label={words.documentTypes} className="omp-graph-legend">
						{typeCounts.length > 1 &&
							typeCounts.map(({ type, count }) => (
								<Chip
									data-graph-type={type}
									icon={<TypeDot node={{ kind: "document", type }} />}
									key={type}
									onPressedChange={on => {
										const next = new Set(types);
										if (on) next.add(type);
										else next.delete(type);
										setTypes(next);
									}}
									pressed={types.has(type)}
								>
									{words.types[type]} {count}
								</Chip>
							))}
						<span className="omp-graph-figures">
							{fill(words.graphFigures, { nodes: model.nodes.length, links: model.links.length })}
						</span>
					</fieldset>
				</div>
			)}
		</div>
	);
}

/** What both leave; null for everything. */
function intersect(a: ReadonlySet<number> | null, b: ReadonlySet<number> | null): ReadonlySet<number> | null {
	return a && b ? new Set([...a].filter(index => b.has(index))) : (a ?? b);
}

/** The graph in words: every page, busiest first, with the pages it is linked to. */
function GraphList({
	model,
	lit,
	typeName,
	onOpen,
}: {
	model: GraphModel;
	lit: ReadonlySet<number> | null;
	typeName: (node: GraphNode) => string;
	onOpen: (node: GraphNode) => void;
}) {
	const words = useHomeWords();
	const replaced = new Set(model.links.filter(link => link.kind === "supersedes").map(link => link.target));
	const rows = model.nodes
		.map((node, index) => ({ node, index, near: [...new Set(model.near[index] ?? [])] }))
		.filter(({ index }) => !lit || lit.has(index))
		.sort((a, b) => b.node.degree - a.node.degree || a.node.title.localeCompare(b.node.title));
	const state = (node: GraphNode, index: number): string | undefined => {
		if (node.kind === "missing") return undefined;
		if (replaced.has(index)) return words.replaced;
		return node.degree === 0 ? words.orphans : undefined;
	};
	return (
		<ul aria-label={words.graph} className="min-h-0 flex-1 overflow-y-auto p-1.5" data-home-graph-list>
			{rows.slice(0, LIST_LIMIT).map(({ node, index, near }) => (
				<li key={node.id}>
					<ListRow
						description={near
							.slice(0, 6)
							.map(at => model.nodes[at]?.title)
							.join(", ")}
						leading={<TypeDot node={node} />}
						meta={[typeName(node), state(node, index), fill(words.links, { n: node.degree })]
							.filter(Boolean)
							.join(" · ")}
						onClick={() => onOpen(node)}
						size="sm"
						title={node.title}
						titleText={node.path ?? undefined}
					/>
				</li>
			))}
			{rows.length === 0 && (
				<li>
					<EmptyState size="row" title={words.graphEmpty} />
				</li>
			)}
			{rows.length > LIST_LIMIT && (
				<li className="px-2 py-1 text-sc-xs text-(--sc-text-muted)">
					{fill(words.moreDocuments, { n: rows.length - LIST_LIMIT })}
				</li>
			)}
		</ul>
	);
}
