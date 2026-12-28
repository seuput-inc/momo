/**
 * One commit in words: what was learned, of what kind, for which project, in which document and when. A commit of this
 * computer's curator has a receipt that says so. Any other one is told by the documents it changed.
 */
import { BookCheck, FolderGit2, GitCommitHorizontal, type LucideIcon, PencilLine, Sparkles, Undo2 } from "lucide-react";
import { type RefObject, useMemo, useRef } from "react";
import type { HomeCommit, HomeCurator, HomeNode, HomeReceipt } from "../../../shared/home-repo";
import { fill, type HomeWords, useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { ListRow, TimeAgo } from "../common";
import { useChangedPaths } from "./commit-changes";
import { documentType, projectName, projectOf } from "./graph-model";
import { useHomeRead, useHomeRevision } from "./use-home-read";

type CommitKind = keyof HomeWords["commits"];

/** The subjects the native service gives its own commits (`home_repo/sync.rs`, `service/bindings/organize.rs`). */
const SUBJECTS: Record<string, CommitKind> = {
	"Integrate verified knowledge": "learned",
	"Revert knowledge change": "reverted",
	"Update knowledge documents": "saved",
	"Organize existing knowledge": "repaired",
	"Organize knowledge documents": "organized",
	"Initialize knowledge repository": "first",
};
const ICONS: Record<CommitKind, LucideIcon> = {
	learned: Sparkles,
	reverted: Undo2,
	saved: PencilLine,
	repaired: BookCheck,
	organized: BookCheck,
	first: FolderGit2,
};

/** What this computer's curator recorded of a commit it made. */
export interface LearnedCommit {
	curator?: HomeCurator;
	/** None for a repair of existing documents. */
	receipts: HomeReceipt[];
}

export function useLearnedCommits(): ReadonlyMap<string, LearnedCommit> {
	const revision = useHomeRevision();
	const learning = useHomeRead({ op: "learning" as const, limit: 200 }, revision);
	return useMemo(() => {
		const commits = new Map<string, LearnedCommit>();
		for (const receipt of learning.data?.receipts ?? []) {
			const { commit, curator } = receipt;
			if (!commit) continue;
			const known = commits.get(commit);
			if (known) known.receipts.push(receipt);
			else commits.set(commit, { curator, receipts: [receipt] });
		}
		for (const { commit, curator } of learning.data?.refactors ?? []) commits.set(commit, { curator, receipts: [] });
		return commits;
	}, [learning.data]);
}

/** Every document by its path, for a list that names many. */
export function useNodesByPath(): ReadonlyMap<string, HomeNode> {
	const nodes = useHomeRepoStore(state => state.nodes);
	return useMemo(() => new Map(nodes.map(node => [node.path, node])), [nodes]);
}

const unique = (items: readonly string[]) => [...new Set(items.filter(Boolean))];

export interface CommitWords {
	icon: LucideIcon;
	learned: boolean;
	title: string;
	/** The kind of what was learned, or what the commit did. */
	kind: string;
	projects: string;
	/** The changed documents, or their file names where the title already names them. */
	documents: string;
}

export function commitWords(
	words: HomeWords,
	subject: string,
	learned: LearnedCommit | undefined,
	paths: readonly string[] | null,
	nodes: ReadonlyMap<string, HomeNode>,
): CommitWords {
	const many = (names: readonly string[]) =>
		names.length > 1 ? fill(words.andMore, { name: names[0] ?? "", n: names.length - 1 }) : (names[0] ?? "");
	const receipts = learned?.receipts ?? [];
	const kind = receipts.length > 0 ? "learned" : SUBJECTS[subject];
	// The service puts "…" in place of a title it no longer passes on.
	const lessons = receipts.map(({ proposal }) => proposal.title).filter(title => title && title !== "…");
	const changed = paths ?? [];
	const files = changed.map(path => path.slice(path.lastIndexOf("/") + 1));
	const titles = changed.map((path, at) => nodes.get(path)?.title ?? files[at]?.replace(/\.md$/i, "") ?? "");
	const kinds =
		receipts.length > 0
			? receipts.map(({ proposal }) => words.kinds[proposal.kind])
			: kind === "learned"
				? changed.map(path => words.types[documentType(path)])
				: [];
	const scopes = receipts.flatMap(({ proposal }) => proposal.appliesTo.filter(scope => scope.startsWith("project/")));
	const projects =
		scopes.length > 0
			? scopes.map(projectName)
			: changed.map(path => projectOf(nodes.get(path) ?? { path, appliesTo: [] }));
	// A subject somebody else wrote says more than a file name.
	const title = many(lessons) || (kind ? many(titles) || words.commits[kind] : subject);
	const documents = many(titles);
	return {
		icon: kind ? ICONS[kind] : GitCommitHorizontal,
		learned: kind === "learned" || learned !== undefined,
		title,
		kind: unique(kinds).join(", ") || (kind && title !== words.commits[kind] ? words.commits[kind] : ""),
		projects: unique(projects).join(", "),
		documents: documents === title ? many(files) : documents,
	};
}

interface CommitRowProps {
	commit: HomeCommit;
	learned: LearnedCommit | undefined;
	nodes: ReadonlyMap<string, HomeNode>;
	selected?: boolean;
	onClick: () => void;
}

/** A row of the history. Its documents are read when it comes on screen. */
export function CommitRow(props: CommitRowProps) {
	const row = useRef<HTMLDivElement>(null);
	const paths = useChangedPaths(props.commit.oid, row);
	return <Row {...props} paths={paths} row={row} />;
}

/** A commit among one document's own: which document it changed is known. */
export function DocumentCommitRow({ path, ...props }: CommitRowProps & { path: string }) {
	return <Row {...props} own paths={[path]} />;
}

function Row({
	commit,
	learned,
	nodes,
	selected,
	onClick,
	paths,
	own,
	row,
}: CommitRowProps & { paths: readonly string[] | null; own?: boolean; row?: RefObject<HTMLDivElement | null> }) {
	const words = useHomeWords();
	const said = commitWords(words, commit.subject, learned, paths, nodes);
	const lesson = learned !== undefined && learned.receipts.length > 0;
	// Beside the document itself its name is no news: the kind of change is.
	const title = own && !lesson && said.kind ? said.kind : said.title;
	const parts = own ? [title === said.kind ? "" : said.kind] : [said.kind, said.projects, said.documents];
	const Icon = said.icon;
	return (
		<div ref={row}>
			<ListRow
				accessibleName="row"
				description={parts.filter(Boolean).join(" · ")}
				descriptionLines={2}
				leading={<Icon aria-hidden className={said.learned ? "text-(--sc-accent)" : undefined} />}
				meta={<TimeAgo iso={new Date(commit.timestamp).toISOString()} />}
				onClick={onClick}
				rowProps={{ "data-home-commit-row": commit.oid }}
				selected={selected}
				size="sm"
				title={title}
				titleLines={2}
				titleText={title}
			/>
		</div>
	);
}
