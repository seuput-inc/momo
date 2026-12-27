/** The home repo's left pane: the filter, favourites, recent documents, the folders and one line of repository state. */
import {
	FilePlus2,
	FileText,
	Folder,
	FolderOpen,
	Pin,
	ShieldAlert,
	ShieldCheck,
	Star,
	TriangleAlert,
} from "lucide-react";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import type { HomeNode } from "../../../shared/home-repo";
import { fill, useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import {
	IconButton,
	InlineNotice,
	LinkButton,
	ListRow,
	SearchField,
	SectionLabel,
	Tooltip,
	type TreeNode,
	TreeView,
} from "../common";
import { errorText, maySave } from "./home-actions";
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
}: {
	filter: string;
	onFilter: (filter: string) => void;
	onNew: () => void;
	/** A document was opened from here (a phone's sheet closes). */
	onPicked?: () => void;
}) {
	const words = useHomeWords();
	const nodes = useHomeRepoStore(state => state.nodes);
	const listed = useHomeRepoStore(state => state.listed);
	const truncated = useHomeRepoStore(state => state.truncated);
	const failure = useHomeRepoStore(state => state.failure);
	const path = useHomeRepoStore(state => state.path);
	const marks = useHomeRepoStore(state => state.marks);
	const drafts = useHomeRepoStore(state => state.drafts);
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
	const recents = list(marks.recents)
		.filter(node => node.path !== path)
		.slice(0, 5);
	const shortcuts = (label: string, items: HomeNode[], icon: ReactNode) =>
		items.length > 0 && (
			<section aria-label={label} className="px-1.5 pt-1">
				<SectionLabel as="h3" className="px-1.5 pb-0.5">
					{label}
				</SectionLabel>
				{items.map(node => (
					<ListRow
						key={node.path}
						leading={icon}
						onClick={() => pick(node.path)}
						selected={node.path === path}
						size="sm"
						title={node.title}
						titleText={node.path}
					/>
				))}
			</section>
		);

	return (
		<div className="flex min-h-0 flex-1 flex-col" data-home-tree>
			<div className="flex shrink-0 items-center gap-1 p-1.5">
				<div className="min-w-0 flex-1">
					<SearchField
						controlSize="sm"
						label={words.filter}
						onValueChange={onFilter}
						placeholder={words.filter}
						value={filter}
					/>
				</div>
				{maySave() && <IconButton icon={<FilePlus2 />} label={words.newDocument} onClick={onNew} size="sm" />}
			</div>
			<div className="min-h-0 flex-1 overflow-y-auto pb-2">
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
						selectedId={path}
					/>
				)}
				{listed && !filtering && (
					<>
						{shortcuts(words.favourites, favourites, <Star aria-hidden className="size-(--sc-icon-sm)" />)}
						{shortcuts(words.recents, recents, <FileText aria-hidden className="size-(--sc-icon-sm)" />)}
						<section aria-label={words.files} className="px-1.5 pt-1">
							<SectionLabel as="h3" className="px-1.5" count={nodes.length}>
								{words.files}
							</SectionLabel>
							<TreeView
								emptyMessage={words.noMatch}
								expanded={expanded}
								nodes={branch(tree)}
								onExpandedChange={setExpanded}
								selectedId={path}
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

/** One line at the foot: the secret firewall and where the last commit is. */
function RepositoryState({ onPicked }: { onPicked?: () => void }) {
	const words = useHomeWords();
	const snapshot = useHomeRepoStore(state => state.snapshot);
	const saveFailure = useHomeRepoStore(state => state.saveFailure);
	if (!snapshot) return null;
	const blocked =
		snapshot.error === "secret_detected" ||
		(saveFailure !== null && errorText(words, saveFailure.error) === words.errors.secret_detected);
	const Shield = blocked ? ShieldAlert : ShieldCheck;
	const cause = snapshot.error ? words.errors[snapshot.error] : words.sync_[snapshot.sync];
	return (
		<div
			className="flex h-7 shrink-0 items-center gap-1.5 border-t border-(--sc-line) px-3 text-sc-xs text-(--sc-text-muted)"
			data-home-state={snapshot.sync}
		>
			<Shield aria-hidden className={blocked ? "size-3.5 text-(--sc-danger)" : "size-3.5 text-(--sc-success)"} />
			<span className="truncate" data-home-firewall={blocked ? "blocked" : "on"}>
				{words.firewall} {blocked ? words.firewallBlocked : words.firewallOn}
			</span>
			<span className="ml-auto" />
			<Tooltip content={cause}>
				{snapshot.sync === "conflict" ? (
					<LinkButton
						className="text-sc-xs"
						onClick={() => {
							useHomeRepoStore.getState().show("inbox", "conflicts");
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
