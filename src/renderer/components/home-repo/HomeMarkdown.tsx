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
import { MarkdownImage, type MarkdownMarks, MarkdownRenderer } from "../../lib/markdown";
import { isExternalWebUrl, openExternal } from "../../lib/open-external";
import { useHomeWords } from "../../locales/home-repo";
import { type SessionRuntime, SessionRuntimeProvider } from "../../stores/session-runtime-context";
import { HoverCard } from "../common";
import { readFrontmatter } from "./frontmatter";
import { Rows } from "./Rows";
import { useHomeRead, useHomeRevision } from "./use-home-read";
import { decoded, type LinkTarget, linkTarget, remarkWikiLinks, WIKI_HREF } from "./wiki-links";

const LINK =
	"text-[var(--sc-md-link)] underline decoration-[var(--sc-md-link-url)] hover:decoration-[var(--sc-md-link)]";
/** Characters of a page a hover shows. */
const PREVIEW_CHARS = 900;

/** An empty tab id: nothing in the text falls back to the session behind the page. */
const DOCUMENT_RUNTIME: SessionRuntime = {
	readOnly: true,
	tabId: "",
	command: async request => ({
		type: "response",
		command: request.type,
		success: false,
		error: "A document has no session.",
	}),
	stores: new Map(),
};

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
		<HoverCard content={target.path ? <LinkPreview target={target} /> : words.missingPage}>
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

/** What a link points to: the section it names, else the start of the page. Its own links stay text. */
function LinkPreview({ target }: { target: LinkTarget }) {
	const words = useHomeWords();
	const revision = useHomeRevision();
	const section = useHomeRead(
		target.path && target.heading ? { op: "section" as const, path: target.path, heading: target.heading } : null,
		revision,
	);
	// The heading may be gone while the page stays.
	const whole = !target.heading || section.error !== null;
	const page = useHomeRead(target.path && whole ? { op: "document" as const, path: target.path } : null, revision);
	if (whole && page.error !== null) return <span className="text-(--sc-text-muted)">{words.readFailed}</span>;
	const text = whole ? page.data?.markdown.slice(readFrontmatter(page.data.markdown).bodyStart) : section.data?.text;
	if (text === undefined) return <Rows count={3} />;
	return (
		<div className="max-h-72 overflow-hidden" data-wiki-preview>
			<div className="truncate text-sc-xs text-(--sc-text-muted)">
				{target.path}
				{target.heading && section.error !== null && ` · ${words.missingHeading}`}
			</div>
			<LinksContext.Provider value={null}>
				<MarkdownRenderer content={text.slice(0, PREVIEW_CHARS)} marks={HOME_MARKS} />
			</LinksContext.Provider>
		</div>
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
		<SessionRuntimeProvider runtime={DOCUMENT_RUNTIME}>
			<LinksContext.Provider value={links}>
				<MarkdownRenderer content={body} marks={HOME_MARKS} />
			</LinksContext.Provider>
		</SessionRuntimeProvider>
	);
}
