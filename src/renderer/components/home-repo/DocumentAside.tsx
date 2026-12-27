/**
 * The right pane: the document's neighbours as a small graph, its headings with the one being read, what links to it,
 * what names it without a link, what is near it, and the commits that changed it.
 */
import { Sparkles } from "lucide-react";
import { useMemo } from "react";
import type { HomeCommit, HomeCurator, HomeEdge } from "../../../shared/home-repo";
import { useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { InlineNotice, ListRow, PanelSection, TimeAgo } from "../common";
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
	const titles = useMemo(() => new Map(nodes.map(node => [node.path, node.title])), [nodes]);
	const backlinks = links.data?.backlinks ?? [];
	const related = useMemo(
		() => (path && links.data ? relatedDocuments(path, nodes, links.data.links, links.data.backlinks) : []),
		[path, nodes, links.data],
	);
	const node = useMemo(() => nodes.find(item => item.path === path), [nodes, path]);
	const open = (target: string, heading?: string) => {
		useHomeRepoStore.getState().open(target, heading);
		onPicked?.();
	};
	const top = Math.min(...outline.map(item => item.level));
	const none = <p className="px-2 text-sc-xs text-(--sc-text-subtle)">{words.none}</p>;
	return (
		<div className="min-h-0 flex-1 overflow-y-auto" data-home-aside>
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
			<PanelSection className="px-1.5 pt-2 pb-1.5" label={words.outline} name="home-outline">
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
				className="px-1.5 pt-2 pb-1.5"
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
						title={titles.get(edge.source) ?? edge.source}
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
				<PanelSection className="px-1.5 pt-2 pb-1.5" label={words.related} name="home-related">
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
			<PanelSection className="px-1.5 pt-2 pb-1.5" label={words.changes} name="home-history">
				{history.data === null && history.error === null && path && <Rows count={2} />}
				{history.error !== null && (
					<InlineNotice title={errorText(words, history.error, words.readFailed)} tone="warning" />
				)}
				{history.data?.commits.length === 0 && none}
				{history.data?.commits.map(commit => (
					<CommitRow
						commit={commit}
						key={commit.oid}
						learned={learned.has(commit.oid)}
						onClick={() => {
							useHomeRepoStore.getState().show("inbox", "history", commit.oid);
							onPicked?.();
						}}
					/>
				))}
			</PanelSection>
		</div>
	);
}

/** A receipt without engine metadata still identifies a commit the curator made. */
export function useLearnedCommits(): ReadonlyMap<string, HomeCurator | undefined> {
	const revision = useHomeRevision();
	const learning = useHomeRead({ op: "learning" as const, limit: 200 }, revision);
	return useMemo(() => {
		const commits = new Map<string, HomeCurator | undefined>();
		for (const { commit, curator } of learning.data?.receipts ?? []) {
			if (commit) commits.set(commit, curator);
		}
		for (const { commit, curator } of learning.data?.refactors ?? []) commits.set(commit, curator);
		return commits;
	}, [learning.data]);
}

export function CommitRow({
	commit,
	learned,
	selected,
	onClick,
}: {
	commit: HomeCommit;
	learned: boolean;
	selected?: boolean;
	onClick: () => void;
}) {
	const words = useHomeWords();
	return (
		<ListRow
			leading={
				learned ? (
					<Sparkles aria-label={words.learned} className="size-(--sc-icon-sm) text-(--sc-accent)" role="img" />
				) : undefined
			}
			meta={<TimeAgo iso={new Date(commit.timestamp).toISOString()} />}
			onClick={onClick}
			selected={selected}
			size="sm"
			title={commit.subject}
			titleText={commit.oid.slice(0, 10)}
		/>
	);
}
