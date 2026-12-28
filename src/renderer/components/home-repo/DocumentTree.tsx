/**
 * The home repo's left pane: the filter with the recent documents in a menu, the graph, the inbox with what waits in it
 * and the history, favourites, the folders and one line of repository state.
 */
import {
	Clock,
	FilePlus2,
	FileText,
	Folder,
	FolderOpen,
	History,
	Inbox,
	type LucideIcon,
	Pin,
	ShieldAlert,
	ShieldCheck,
	Star,
	StarOff,
	TriangleAlert,
	Waypoints,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import type { HomeNode } from "../../../shared/home-repo";
import { uiLocale } from "../../lib/format";
import { fill, useHomeWords } from "../../locales/home-repo";
import { type HomeView, homeError, useHomeRepoStore } from "../../stores/home-repo";
import {
	Badge,
	IconButton,
	InlineNotice,
	LinkButton,
	ListRow,
	MenuButton,
	SearchField,
	SectionLabel,
	Tooltip,
	type TreeNode,
	TreeView,
} from "../common";
import { blockedTitle, errorText, maySave, showHomeView } from "./home-actions";
import { filterDocuments, foldersOf, folderTree, type HomeFolder } from "./home-tree";
import { Rows } from "./Rows";

/** Rows of one folder or one filter result drawn at once; the filter reaches the rest. */
const ROW_LIMIT = 300;

function mark(node: HomeNode, words: ReturnType<typeof useHomeWords>): ReactNode {
	if (node.indexError)
		return (
			<TriangleAlert aria-label={words.unreadableYaml} className="size-3 shrink-0 text-(--sc-warning)" role="img" />
		);
	if (node.pinned) return <Pin aria-label={words.pinned} className="size-3 shrink-0" role="img" />;
	return undefined;
}

export function DocumentTree({
	filter,
	onFilter,
	onNew,
	onPicked,
	work,
}: {
	filter: string;
	onFilter: (filter: string) => void;
	onNew: () => void;
	/** A document was opened from here (a phone's sheet closes). */
	onPicked?: () => void;
	/** How much waits in the inbox, for the menu of views; a phone has that menu in its header and gives none. */
	work?: number;
}) {
	const words = useHomeWords();
	const view = useHomeRepoStore(state => state.view);
	const nodes = useHomeRepoStore(state => state.nodes);
	const listed = useHomeRepoStore(state => state.listed);
	const truncated = useHomeRepoStore(state => state.truncated);
	const failure = useHomeRepoStore(state => state.failure);
	const path = useHomeRepoStore(state => state.path);
	const marks = useHomeRepoStore(state => state.marks);
	const drafts = useHomeRepoStore(state => state.drafts);
	/** The row of the document on screen; beside the graph or the inbox no document is. */
	const shown = view === "document" ? path : null;
	const [expanded, setExpanded] = useState<Set<string>>(() => new Set(path ? foldersOf(path) : []));
	useEffect(() => {
		if (path)
			setExpanded(open =>
				foldersOf(path).every(folder => open.has(folder)) ? open : new Set([...open, ...foldersOf(path)]),
			);
	}, [path]);

	const pick = (target: string) => {
		useHomeRepoStore.getState().open(target);
		onPicked?.();
	};
	const row = (node: HomeNode): TreeNode => ({
		id: node.path,
		label: node.title,
		icon: <FileText className="size-(--sc-icon-sm)" />,
		trailing: drafts[node.path] ? (
			<span aria-label={words.unsaved} className="size-1.5 shrink-0 rounded-full bg-(--sc-warning)" role="img" />
		) : (
			mark(node, words)
		),
		className: node.status === "archived" || node.status === "superseded" ? "opacity-60" : undefined,
		onClick: () => pick(node.path),
	});
	const more = (id: string, count: number): TreeNode => ({
		id: `more:${id}`,
		label: fill(words.moreDocuments, { n: count }),
		className: "italic",
	});
	const tree = useMemo(() => folderTree(nodes), [nodes]);
	const branch = (folder: HomeFolder): TreeNode[] => [
		...folder.folders.map(child => ({
			id: child.path,
			label: child.name,
			icon: expanded.has(child.path) ? (
				<FolderOpen className="size-(--sc-icon-sm)" />
			) : (
				<Folder className="size-(--sc-icon-sm)" />
			),
			trailing: (
				<span className="shrink-0 text-sc-2xs text-(--sc-text-muted) tabular-nums" data-folder-count={child.path}>
					{child.count.toLocaleString(uiLocale())}
				</span>
			),
			// A folded folder's rows are not built: a repository can hold ten thousand documents.
			children: expanded.has(child.path) ? branch(child) : [{ id: `${child.path}/`, label: "" }],
		})),
		...folder.documents.slice(0, ROW_LIMIT).map(row),
		...(folder.documents.length > ROW_LIMIT ? [more(folder.path, folder.documents.length - ROW_LIMIT)] : []),
	];
	const filtering = filter.trim() !== "";
	const found = useMemo(() => (filtering ? filterDocuments(nodes, filter) : []), [nodes, filter, filtering]);
	const known = useMemo(() => new Map(nodes.map(node => [node.path, node])), [nodes]);
	const list = (paths: readonly string[]) => paths.flatMap(item => known.get(item) ?? []);
	const favourites = list(marks.favourites);
	const recents = list(marks.recents).filter(node => node.path !== shown);
	return (
		<div className="flex min-h-0 flex-1 flex-col" data-home-tree>
			<div className="flex shrink-0 items-center gap-1 p-1.5">
				<div className="min-w-0 flex-1">
					<SearchField
						controlSize="sm"
						label={words.filter}
						onValueChange={onFilter}
						placeholder={words.filterShort}
						shortcut={work === undefined ? undefined : "⌘K"}
						value={filter}
					/>
				</div>
				{recents.length > 0 && (
					<MenuButton
						align="end"
						data-home-recents
						icon={<Clock />}
						items={recents.map(node => ({ id: node.path, label: node.title, onSelect: () => pick(node.path) }))}
						label={words.recents}
						size="sm"
						variant="ghost"
					/>
				)}
				{maySave() && <IconButton icon={<FilePlus2 />} label={words.newDocument} onClick={onNew} size="sm" />}
			</div>
			{work !== undefined && <Views work={work} />}
			<div className="omp-home-dense min-h-0 flex-1 overflow-y-auto pb-1">
				{failure !== null && (
					<InlineNotice className="px-2" title={errorText(words, failure, words.readFailed)} tone="warning" />
				)}
				{!listed && failure === null && <Rows count={8} />}
				{listed && filtering && (
					<TreeView
						emptyMessage={words.noMatch}
						expanded={expanded}
						nodes={[
							...found.slice(0, ROW_LIMIT).map(row),
							...(found.length > ROW_LIMIT ? [more("filter", found.length - ROW_LIMIT)] : []),
						]}
						onExpandedChange={setExpanded}
						selectedId={shown}
					/>
				)}
				{listed && !filtering && (
					<>
						{favourites.length > 0 && (
							<section aria-label={words.favourites} className="px-1.5">
								<SectionLabel as="h3" className="px-1.5">
									{words.favourites}
								</SectionLabel>
								{favourites.map(node => (
									<ListRow
										actionCount={1}
										actions={
											<IconButton
												icon={<StarOff />}
												label={words.removeFavourite}
												onClick={() => useHomeRepoStore.getState().toggleFavourite(node.path)}
												size="sm"
											/>
										}
										actionsOnHover
										key={node.path}
										leading={<Star aria-hidden className="size-(--sc-icon-sm)" />}
										onClick={() => pick(node.path)}
										selected={node.path === shown}
										size="sm"
										title={node.title}
										titleText={node.path}
									/>
								))}
							</section>
						)}
						<section aria-label={words.files} className="px-1.5">
							<SectionLabel as="h3" className="px-1.5" count={nodes.length}>
								{words.files}
							</SectionLabel>
							<TreeView
								emptyMessage={words.noMatch}
								expanded={expanded}
								nodes={branch(tree)}
								onExpandedChange={setExpanded}
								selectedId={shown}
							/>
						</section>
					</>
				)}
				{truncated && <p className="px-3 text-sc-xs text-(--sc-text-muted)">{words.partial}</p>}
			</div>
			<RepositoryState onPicked={onPicked} />
		</div>
	);
}

/** What is not a document: the graph, the inbox with how much waits in it, and the commits. */
function Views({ work }: { work: number }) {
	const words = useHomeWords();
	const view = useHomeRepoStore(state => state.view);
	const row = (name: Exclude<HomeView, "document">, label: string, Icon: LucideIcon, meta?: ReactNode) => (
		<ListRow
			leading={<Icon aria-hidden className="size-(--sc-icon-sm)" />}
			meta={meta}
			onClick={() => showHomeView(name)}
			rowProps={{ "data-home-view": name }}
			selected={view === name}
			size="sm"
			title={label}
		/>
	);
	return (
		<nav aria-label={words.views} className="omp-home-dense shrink-0 px-1.5 pb-1">
			{row("graph", words.graph, Waypoints)}
			{row(
				"inbox",
				words.inbox,
				Inbox,
				work > 0 ? <Badge size="xs">{work.toLocaleString(uiLocale())}</Badge> : undefined,
			)}
			{row("history", words.changes, History)}
		</nav>
	);
}

/** One line at the foot: the firewall, its details in the inbox, and where the last commit is. */
function RepositoryState({ onPicked }: { onPicked?: () => void }) {
	const words = useHomeWords();
	const snapshot = useHomeRepoStore(state => state.snapshot);
	const saveFailure = useHomeRepoStore(state => state.saveFailure);
	const details = useHomeRepoStore(state => state.blocked);
	const inInbox = useHomeRepoStore(state => state.view === "inbox");
	if (!snapshot) return null;
	const blocked =
		!!details ||
		snapshot.error === "secret_detected" ||
		(saveFailure !== null && homeError(saveFailure.error) === "secret_detected");
	const Shield = blocked ? ShieldAlert : ShieldCheck;
	const cause = snapshot.error ? words.errors[snapshot.error] : words.sync_[snapshot.sync];
	const firewall = details
		? blockedTitle(words, details)
		: `${words.firewall} ${blocked ? words.firewallBlocked : words.firewallOn}`;
	return (
		<div
			className="flex h-7 shrink-0 items-center gap-1.5 border-t border-(--sc-line) px-3 text-sc-xs text-(--sc-text-muted)"
			data-home-state={snapshot.sync}
		>
			<Shield aria-hidden className={blocked ? "size-3.5 text-(--sc-danger)" : "size-3.5 text-(--sc-success)"} />
			{details && !inInbox ? (
				<LinkButton
					aria-label={`${firewall} · ${words.inbox}`}
					className="truncate"
					data-home-firewall="blocked"
					onClick={() => {
						showHomeView("inbox");
						onPicked?.();
					}}
				>
					{firewall}
				</LinkButton>
			) : (
				<span className="truncate" data-home-firewall={blocked ? "blocked" : "on"}>
					{firewall}
				</span>
			)}
			<span className="ml-auto" />
			<Tooltip content={cause}>
				{snapshot.sync === "conflict" ? (
					<LinkButton
						className="text-sc-xs"
						onClick={() => {
							showHomeView("inbox");
							onPicked?.();
						}}
					>
						{words.sync_.conflict}
					</LinkButton>
				) : (
					<span className={snapshot.sync === "blocked" ? "text-(--sc-danger)" : undefined} tabIndex={0}>
						{words.sync_[snapshot.sync]}
					</span>
				)}
			</Tooltip>
		</div>
	);
}
