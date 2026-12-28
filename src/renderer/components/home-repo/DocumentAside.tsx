/**
 * The right pane: the document's neighbours as a small graph, its headings with the one being read, what links to it,
 * what names it without a link, what is near it, and the commits that changed it.
 */
import { useMemo } from "react";
import type { HomeEdge } from "../../../shared/home-repo";
import { useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { InlineNotice, ListRow, PanelSection } from "../common";
import { DocumentCommitRow, useLearnedCommits, useNodesByPath } from "./CommitRow";
import { withoutWikiMarks } from "./excerpt";
import { errorText } from "./home-actions";
import { MentionsSection } from "./MentionsSection";
import { MiniGraph } from "./MiniGraph";
import type { OutlineItem } from "./outline";
import { Rows } from "./Rows";
import { useReadingPlace } from "./reading-place";
import { relatedDocuments } from "./related";
import { type HomeReading, useHomeRead, useHomeRevision } from "./use-home-read";

const HISTORY_LIMIT = 20;

export function DocumentAside({
	outline,
	links,
	index,
	onHeading,
	onGraph,
	onMissing,
	onPicked,
}: {
	outline: readonly OutlineItem[];
	index: ReadonlyMap<string, string | null>;
	links: HomeReading<{ links: HomeEdge[]; backlinks: HomeEdge[] }>;
	onHeading: (item: number) => void;
	/** Shows the whole graph around the document. */
	onGraph: () => void;
	/** A page nobody wrote was picked. */
	onMissing?: (name: string) => void;
	/** Something was opened from here (a phone's sheet closes). */
	onPicked?: () => void;
}) {
	const words = useHomeWords();
	const path = useHomeRepoStore(state => state.path);
	const nodes = useHomeRepoStore(state => state.nodes);
	const markdown = useHomeRepoStore(state => (state.path ? state.documents[state.path]?.markdown : undefined));
	const active = useReadingPlace(state => state.active);
	const revision = useHomeRevision();
	const history = useHomeRead(path ? { op: "history" as const, path, limit: HISTORY_LIMIT } : null, revision);
	const learned = useLearnedCommits();
	const known = useNodesByPath();
	const backlinks = links.data?.backlinks ?? [];
	const related = useMemo(
		() => (path && links.data ? relatedDocuments(path, nodes, links.data.links, links.data.backlinks) : []),
		[path, nodes, links.data],
	);
	const node = path ? known.get(path) : undefined;
	const open = (target: string, heading?: string) => {
		useHomeRepoStore.getState().open(target, heading);
		onPicked?.();
	};
	const top = Math.min(...outline.map(item => item.level));
	const none = <p className="px-2 text-sc-xs text-(--sc-text-subtle)">{words.none}</p>;
	return (
		<div className="omp-home-dense min-h-0 flex-1 overflow-y-auto" data-home-aside>
			{path && links.data && (
				<MiniGraph
					backlinks={links.data.backlinks}
					links={links.data.links}
					nodes={nodes}
					onGraph={() => {
						onGraph();
						onPicked?.();
					}}
					onMissing={
						onMissing &&
						(name => {
							onPicked?.();
							onMissing(name);
						})
					}
					onOpen={open}
					path={path}
				/>
			)}
			<PanelSection className="px-1.5 pt-1.5 pb-1" label={words.outline} name="home-outline">
				{outline.length === 0
					? none
					: outline.map((item, at) => (
							<ListRow
								key={`${item.offset}:${item.heading}`}
								onClick={() => {
									onHeading(at);
									onPicked?.();
								}}
								rowProps={{ style: { paddingLeft: `${0.5 + (item.level - top) * 0.75}rem` } }}
								selected={at === active}
								size="sm"
								title={item.heading}
							/>
						))}
			</PanelSection>
			<PanelSection
				className="px-1.5 pt-1.5 pb-1"
				figure={links.data ? backlinks.length : undefined}
				label={words.backlinks}
				name="home-backlinks"
			>
				{links.data === null && links.error === null && path && <Rows count={2} />}
				{links.error !== null && (
					<InlineNotice title={errorText(words, links.error, words.readFailed)} tone="warning" />
				)}
				{links.data && backlinks.length === 0 && none}
				{backlinks.map((edge, at) => (
					<ListRow
						description={edge.excerpt && withoutWikiMarks(edge.excerpt)}
						descriptionLines={2}
						key={`${edge.source}:${at}`}
						meta={edge.kind === "supersedes" || edge.kind === "superseded_by" ? words.replaced : undefined}
						onClick={() => open(edge.source, edge.heading)}
						size="sm"
						title={known.get(edge.source)?.title ?? edge.source}
						titleText={edge.source}
					/>
				))}
			</PanelSection>
			<MentionsSection
				backlinks={links.data?.backlinks ?? null}
				index={index}
				markdown={markdown}
				node={node}
				nodes={nodes}
				onOpen={open}
			/>
			{related.length > 0 && (
				<PanelSection className="px-1.5 pt-1.5 pb-1" label={words.related} name="home-related">
					{related.map(({ node, shared }) => (
						<ListRow
							key={node.path}
							meta={shared ?? words.linked}
							onClick={() => open(node.path)}
							size="sm"
							title={node.title}
							titleText={node.path}
						/>
					))}
				</PanelSection>
			)}
			<PanelSection className="px-1.5 pt-1.5 pb-1" label={words.changes} name="home-history">
				{history.data === null && history.error === null && path && <Rows count={2} />}
				{history.error !== null && (
					<InlineNotice title={errorText(words, history.error, words.readFailed)} tone="warning" />
				)}
				{history.data?.commits.length === 0 && none}
				{path &&
					history.data?.commits.map(commit => (
						<DocumentCommitRow
							commit={commit}
							key={commit.oid}
							learned={learned.get(commit.oid)}
							nodes={known}
							onClick={() => {
								useHomeRepoStore.getState().show("history", commit.oid);
								onPicked?.();
							}}
							path={path}
						/>
					))}
			</PanelSection>
		</div>
	);
}
