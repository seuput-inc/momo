/**
 * A home repo document as it reads: the app's Markdown with `[[wiki links]]` and links between documents that open
 * here, preview on hover and offer to write a page that does not exist. Nothing in a document reads a file of this
 * computer: the text is drawn as a stored transcript is (`readOnly`), without file links, media or Run buttons.
 */
import { FileQuestion } from "lucide-react";
import {
	type ComponentPropsWithoutRef,
	createContext,
	type MouseEvent,
	type ReactNode,
	useContext,
	useMemo,
} from "react";
import type { Components } from "react-markdown";
import type { HomeEdge } from "../../../shared/home-repo";
import { cx } from "../../lib/format";
import { MarkdownImage, type MarkdownMarks } from "../../lib/markdown";
import { isExternalWebUrl, openExternal } from "../../lib/open-external";
import { useHomeWords } from "../../locales/home-repo";
import { HoverCard } from "../common";
import { DocumentMarkdown } from "./DocumentMarkdown";
import { DocumentPeek } from "./DocumentPeek";
import { readFrontmatter } from "./frontmatter";
import { decoded, linkTarget, remarkWikiLinks, WIKI_HREF } from "./wiki-links";

const LINK =
	"text-[var(--sc-md-link)] underline decoration-[var(--sc-md-link-url)] hover:decoration-[var(--sc-md-link)]";

export interface DocumentLinks {
	/** The document the text belongs to. */
	source: string;
	edges: readonly HomeEdge[];
	index: ReadonlyMap<string, string | null>;
	open: (path: string, heading?: string) => void;
	/** A link to a page nobody wrote was pressed. */
	missing?: (name: string) => void;
}

const LinksContext = createContext<DocumentLinks | null>(null);

function DocumentLink({ node: _node, href, children, ...props }: ComponentPropsWithoutRef<"a"> & { node?: unknown }) {
	const words = useHomeWords();
	const links = useContext(LinksContext);
	const path = (props as Record<string, unknown>)["data-path"];
	if (href && isExternalWebUrl(href))
		return (
			<a
				className={LINK}
				href={href}
				onClick={event => {
					event.preventDefault();
					openExternal(href);
				}}
			>
				{children}
			</a>
		);
	const wiki = href?.startsWith(WIKI_HREF) === true;
	const raw = wiki ? decoded(href.slice(WIKI_HREF.length)) : (href ?? (typeof path === "string" ? path : ""));
	if (!links || !raw || /^[a-z][\w+.-]*:/i.test(raw)) return <>{children}</>;
	const target = linkTarget(links.source, raw, wiki, links.edges, links.index);
	// A path written in prose is a link only when it names a document.
	if (!href && !target.path) return <>{children}</>;
	const press = (event: MouseEvent<HTMLAnchorElement>) => {
		event.preventDefault();
		if (target.path) links.open(target.path, target.heading);
		else links.missing?.(decoded(raw.split("#", 1)[0] ?? "").trim());
	};
	return (
		<HoverCard
			content={
				target.path ? (
					<div data-wiki-preview>
						<DocumentPeek heading={target.heading} path={target.path} />
					</div>
				) : (
					words.missingPage
				)
			}
		>
			<a
				className={cx(LINK, "omp-wiki-link")}
				data-wiki-link={target.path ?? ""}
				data-wiki-missing={target.path ? undefined : ""}
				href={href ?? `#${raw}`}
				onClick={press}
			>
				{children}
			</a>
		</HoverCard>
	);
}

function DocumentImage({ node: _node, src, alt, ...props }: ComponentPropsWithoutRef<"img"> & { node?: unknown }) {
	const source = typeof src === "string" ? src : "";
	if (/^(?:https?|data):/i.test(source)) return <MarkdownImage {...props} alt={alt} src={source} />;
	return (
		<span className="inline-flex items-center gap-1 text-(--sc-text-muted)">
			<FileQuestion aria-hidden className="size-(--sc-icon-sm)" />
			{alt || source}
		</span>
	);
}

const COMPONENTS: Components = {
	a: DocumentLink,
	img: DocumentImage,
	p: ({ node, ...props }) =>
		node?.children.some(child => child.type === "element" && child.tagName === "img") ? (
			<div className="omp-md-p" {...props} />
		) : (
			<p {...props} />
		),
	video: () => null,
	audio: () => null,
};

export const HOME_MARKS: MarkdownMarks = { key: "home-repo", remark: [remarkWikiLinks], components: COMPONENTS };

export function HomeMarkdown({ text, links }: { text: string; links: DocumentLinks }): ReactNode {
	const body = useMemo(() => text.slice(readFrontmatter(text).bodyStart), [text]);
	return (
		<LinksContext.Provider value={links}>
			<DocumentMarkdown content={body} marks={HOME_MARKS} />
		</LinksContext.Provider>
	);
}
