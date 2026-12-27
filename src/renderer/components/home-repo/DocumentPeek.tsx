/** A short look at a document: its name, what it is, its first lines and its last change. */
import { useMemo } from "react";
import { cx } from "../../lib/format";
import { type HomeWords, useHomeWords } from "../../locales/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { Badge } from "../common";
import { useDocumentLook } from "./document-cache";
import { type DocumentKind, documentKind } from "./document-filter";
import { excerptOf, lineOf, sectionOf } from "./excerpt";
import { readFrontmatter } from "./frontmatter";
import { Rows } from "./Rows";

export const kindLabel = (words: HomeWords, kind: DocumentKind): string =>
	kind === "project" ? words.project : words.kinds[kind];

const TAGS = 3;
/** The local day, as the documents' own `updated` is written. */
const dayOf = (time: number): string => {
	const date = new Date(time);
	const two = (part: number) => String(part).padStart(2, "0");
	return `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}`;
};
const TONE: Record<string, "success" | "warning" | "muted"> = {
	active: "success",
	draft: "warning",
	superseded: "warning",
	archived: "muted",
};
export const statusTone = (status: string): "success" | "warning" | "muted" => TONE[status.toLowerCase()] ?? "muted";

export function DocumentPeek({
	path,
	heading,
	found,
	compact,
}: {
	path: string;
	/** The section a link names. */
	heading?: string;
	/** What a search matched in the text; it says more than the first lines. */
	found?: string;
	/** One row of marks and two lines, where the title and the path are on screen already. */
	compact?: boolean;
}) {
	const words = useHomeWords();
	const node = useHomeRepoStore(state => state.nodes.find(item => item.path === path));
	const { text, failed, date } = useDocumentLook(node, true);
	const section = text !== undefined && heading ? sectionOf(text, heading) : null;
	const excerpt = found ? lineOf(found) : text === undefined ? undefined : excerptOf(section ?? text);
	const kind = documentKind(path);
	// The last commit says when; a page not committed yet, or one without history here, may say so itself.
	const stated = useMemo(
		() =>
			text === undefined ? undefined : readFrontmatter(text).fields.find(({ key }) => key === "updated")?.values[0],
		[text],
	);
	const changed = date === null ? stated : dayOf(date);
	if (!node) return <span className="text-(--sc-text-muted)">{words.readFailed}</span>;
	const marks = (
		<div className="flex min-w-0 items-center gap-1.5 overflow-hidden text-sc-xs whitespace-nowrap text-(--sc-text-muted)">
			{kind && <Badge size="xs">{kindLabel(words, kind)}</Badge>}
			<Badge size="xs" variant={statusTone(node.status)}>
				{node.status}
			</Badge>
			{node.tags.slice(0, TAGS).map(tag => (
				<span key={tag}>#{tag}</span>
			))}
			{changed && (
				<span className="ml-auto shrink-0">
					{words.modified} {changed}
				</span>
			)}
		</div>
	);
	return (
		<div className={compact ? "grid gap-1" : "grid gap-1.5"} data-document-peek={path}>
			{!compact && (
				<div className="min-w-0">
					<div className="truncate text-sc-md font-medium text-(--sc-text)">{node.title}</div>
					{heading && (
						<div className="truncate text-sc-xs text-(--sc-text-muted)">
							{text !== undefined && section === null ? `${heading} · ${words.missingHeading}` : `# ${heading}`}
						</div>
					)}
				</div>
			)}
			{marks}
			{failed && !found ? (
				<span className="text-sc-sm text-(--sc-text-muted)">{words.readFailed}</span>
			) : excerpt === undefined ? (
				!compact && <Rows count={2} />
			) : (
				excerpt && (
					<p className={cx("text-sc-sm text-(--sc-text-secondary)", compact ? "line-clamp-2" : "line-clamp-3")}>
						{excerpt}
					</p>
				)
			)}
		</div>
	);
}
