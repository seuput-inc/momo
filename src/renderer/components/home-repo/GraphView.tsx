/** The knowledge graph page: whole or around the open document, its filters, and the same graph as a list. */
import { List, Waypoints } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import type { HomeRead } from "../../../shared/home-repo";
import { fill, useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { Button, Chip, EmptyState, IconButton, InlineNotice, ListRow, SegmentedChoice, Select } from "../common";
import { GraphCanvas } from "./GraphCanvas";
import { type GraphNode, graphClusters, graphModel, projectName } from "./graph-model";
import { errorText, maySave } from "./home-actions";
import { Rows } from "./Rows";
import { useHomeRead, useHomeRevision } from "./use-home-read";

const NODE_LIMIT = 5000;
const LIST_LIMIT = 300;
type Scope = "all" | "local";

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
	const path = useHomeRepoStore(state => state.path);
	const nodes = useHomeRepoStore(state => state.nodes);
	const revision = useHomeRevision();
	const [hops, setHops] = useState<1 | 2>(1);
	const [project, setProject] = useState("");
	const [tag, setTag] = useState("");
	const [status, setStatus] = useState("");
	const [orphans, setOrphans] = useState(true);
	const [missing, setMissing] = useState(true);
	const [listed, setListed] = useState(false);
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
	const model = useMemo(
		() => graph.data && graphModel(graph.data.nodes, graph.data.edges, { orphans: orphans || local, missing }),
		[graph.data, orphans, missing, local],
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
	const open = (node: GraphNode) => {
		if (node.path) useHomeRepoStore.getState().open(node.path);
		else if (maySave()) onMissing(node.title);
	};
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
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-home-graph={scope}>
			<div className="omp-home-graph-bar">
				{leading}
				<SegmentedChoice<Scope>
					aria-label={words.graphScope}
					fit="content"
					onChange={onScope}
					optionAttr="data-graph-scope"
					options={[
						{ value: "all", label: words.graphAll },
						{ value: "local", label: words.graphLocal, disabled: path === null },
					]}
					value={scope}
				/>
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
				{select(words.project, words.anyProject, project, choices.projects, setProject)}
				{select(words.tag, words.anyTag, tag, choices.tags, setTag)}
				{select(words.status, words.anyStatus, status, choices.statuses, setStatus)}
				{!local && (
					<Chip data-graph-orphans onPressedChange={setOrphans} pressed={orphans}>
						{words.orphans}
					</Chip>
				)}
				<Chip data-graph-missing onPressedChange={setMissing} pressed={missing}>
					{words.missing}
				</Chip>
				<span className="ml-auto" />
				{model && (
					<span className="text-sc-xs tabular-nums text-(--sc-text-muted)">
						{fill(words.graphFigures, { nodes: model.nodes.length, links: model.links.length })}
					</span>
				)}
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
			{model &&
				model.nodes.length > 0 &&
				(listed ? (
					<GraphList model={model} onOpen={open} />
				) : (
					<GraphCanvas clusters={clusters} currentPath={path} model={model} onOpen={open} />
				))}
		</div>
	);
}

/** The graph in words: every page, busiest first, with the pages it is linked to. */
function GraphList({
	model,
	onOpen,
}: {
	model: NonNullable<ReturnType<typeof graphModel>>;
	onOpen: (node: GraphNode) => void;
}) {
	const words = useHomeWords();
	const rows = model.nodes
		.map((node, index) => ({ node, near: [...new Set(model.near[index] ?? [])] }))
		.sort((a, b) => b.node.degree - a.node.degree || a.node.title.localeCompare(b.node.title));
	const replaced = new Set(model.links.filter(link => link.kind === "supersedes").map(link => link.target));
	const state = (node: GraphNode): string | undefined => {
		if (node.kind === "missing") return words.missing;
		if (replaced.has(model.nodes.indexOf(node))) return words.replaced;
		return node.degree === 0 ? words.orphans : undefined;
	};
	return (
		<ul aria-label={words.graph} className="min-h-0 flex-1 overflow-y-auto p-1.5" data-home-graph-list>
			{rows.slice(0, LIST_LIMIT).map(({ node, near }) => (
				<li key={node.id}>
					<ListRow
						description={near
							.slice(0, 6)
							.map(at => model.nodes[at]?.title)
							.join(", ")}
						meta={[state(node), fill(words.links, { n: node.degree })].filter(Boolean).join(" · ")}
						onClick={() => onOpen(node)}
						size="sm"
						title={node.title}
						titleText={node.path ?? undefined}
					/>
				</li>
			))}
			{rows.length > LIST_LIMIT && (
				<li className="px-2 py-1 text-sc-xs text-(--sc-text-muted)">
					{fill(words.moreDocuments, { n: rows.length - LIST_LIMIT })}
				</li>
			)}
		</ul>
	);
}
