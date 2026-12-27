import { Info, Lightbulb, type LucideIcon, MessageSquareWarning, OctagonAlert, TriangleAlert } from "lucide-react";
import {
	Children,
	type ComponentPropsWithoutRef,
	createContext,
	isValidElement,
	type MouseEvent,
	type ReactElement,
	type ReactNode,
	useContext,
	useEffect,
	useMemo,
	useState,
} from "react";
import ReactMarkdown, { type Components, defaultUrlTransform, type ExtraProps, type Options } from "react-markdown";
import rehypeSanitize from "rehype-sanitize";
import { CodeBlock as SharedCodeBlock, StreamingCodeBlock } from "../components/chat/CodeBlock";
import { LinkPeek } from "../components/chat/LinkPeek";
import { MermaidBlock } from "../components/chat/MermaidBlock";
import { SvgBlock } from "../components/chat/SvgBlock";
import { Checkbox } from "../components/common/Checkbox";
import { localFilePath, WINDOWS_DRIVE_PATH } from "../components/tools/media/chat-media";
import { useFileLink } from "../components/tools/media/file-actions";
import { useRuntimeTabId, useWorkspaceAccess } from "../stores/session-runtime-context";
import { useTabsStore } from "../stores/tabs";
import { toastError } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import { cx } from "./format";
import { useT } from "./i18n";
import { useLinkMenu } from "./link-menu";
import { LruCache } from "./lru-cache";
import { CodeLineNumbersOverride, MarkdownImage, markdownElements, useCodeLineNumbers } from "./markdown";
import { currentWordFade } from "./markdown-loader";
import { openLocalPath, PathMentionLink, pathLocation, verifyPath } from "./markdown-path-link";
import { rehypeLocalPaths } from "./markdown-paths";
import {
	isMarkdownAlertKind,
	MARKDOWN_ID_PREFIX,
	type MarkdownAlertKind,
	rehypeAlerts,
	rehypeHeadingIds,
} from "./markdown-rehype";
import type { WordFadeHold } from "./markdown-word-fade";
import { isExternalWebUrl, openExternal } from "./open-external";
import { PREVIEW_SCROLL_CODE } from "./preview";
import { remarkCjkAutolink, remarkCjkStrong } from "./remark-cjk";
import { remarkDollarMath } from "./remark-dollar-math";
import { remarkHtmlAsText } from "./remark-html-text";
import { remarkLatexMath } from "./remark-latex-math";
import { remarkListItemNumbers } from "./remark-list-item-numbers";
import { remarkLocalImage } from "./remark-local-image";
import { remarkGfm, remarkMath } from "./remark-parse-syntax";
import { remarkSoftBreaks } from "./remark-soft-breaks";
import { openFenceStart } from "./streaming-markdown";
import { useTabRpc } from "./tab-rpc";

export interface MarkdownRendererProps {
	content: string;
	/** A streaming tail's source offset from which its words fade in (`StreamingText`); only with `streaming`. */
	fadeFrom?: number;
	/** Fading words a selection reaches, which keep their elements (`selectedFadingWords`). */
	fadeHold?: WordFadeHold;
	/**
	 * Text a person typed (a prompt) rather than model output: single-dollar
	 * inline math stays literal, so SQL JSONPath expressions such as
	 * `$.field ... $.other` remain text (display math `$$...$$` still works),
	 * and HTML tags show as typed instead of being rendered.
	 */
	userText?: boolean;
	/**
	 * Force the codeLineNumbers pref on/off. When undefined, code blocks follow
	 * the GUI pref (hydrated from prefs IPC, flips live on Settings changes).
	 * SSR/tests pass this — the pref store's server snapshot is always off.
	 */
	codeLineNumbers?: boolean;
	/**
	 * Source still streaming (the live tail): fences stay plain code — no
	 * highlighting, no diagram or figure — until the block is complete, the
	 * fence the source ends inside is a light block of plain text
	 * (`StreamingCodeBlock`), and the render skips the shared cache it would
	 * only churn.
	 */
	streaming?: boolean;
	/** Marks its page draws in the text, after sanitize. */
	marks?: MarkdownMarks;
}

/** What one page adds to its markdown, with the elements it makes (a room's `@names`, the home repo's `[[links]]`). */
export interface MarkdownMarks {
	/** Two passes that mark every text alike have one key. */
	key: string;
	/** Passes over the parsed Markdown, before it becomes elements: what they add is sanitized like the text itself. */
	remark?: Options["remarkPlugins"];
	/** A pass over the safe tree. */
	rehype?: RehypePlugin;
	components: Components;
}

// Hoisted to module scope: stable plugin arrays and component maps keep
// ReactMarkdown from treating the pipeline as changed on every render.
// remark-math must precede rehype-katex: it parses $...$/$$...$$ into math
// nodes that rehype-katex (rehype chain below) then renders; remarkDollarMath keeps
// prices (`$149 … $26/월`) out of the single-dollar ones. The CJK passes
// bold `**0.1%**이며` and cut bare URLs at glued Korean text. GFM's single
// `~` strikethrough is off: Korean writes ranges as `170~230초`, and two such
// ranges in one line would strike everything between them; `~~x~~` still strikes.
const GFM_OPTIONS = { singleTilde: false } as const;
const REMARK_PLUGINS: NonNullable<Options["remarkPlugins"]> = [
	[remarkGfm, GFM_OPTIONS],
	remarkMath,
	remarkDollarMath,
	remarkLatexMath,
	remarkCjkStrong,
	remarkCjkAutolink,
	remarkLocalImage,
	remarkListItemNumbers,
];
const REMARK_PLUGINS_USER_TEXT: NonNullable<Options["remarkPlugins"]> = [
	[remarkGfm, GFM_OPTIONS],
	[remarkMath, { singleDollarTextMath: false }],
	remarkLatexMath,
	remarkCjkStrong,
	remarkCjkAutolink,
	remarkHtmlAsText,
	remarkSoftBreaks,
	remarkLocalImage,
	remarkListItemNumbers,
];

type SanitizeSchema = NonNullable<Parameters<typeof rehypeSanitize>[0]>;

// Model output is untrusted: allow only a formatting-oriented HTML subset.
// No script/iframe/object/embed/form/input, no on* handlers, no style — every
// attribute not listed here is dropped. hast-util-sanitize shallow-merges over
// the GitHub default schema, so every field that must differ from the default
// is set explicitly.
/** Every drive letter as sanitize's protocol check spells it (exact case): `C`, `c`, … */
const WINDOWS_DRIVES = [..."ABCDEFGHIJKLMNOPQRSTUVWXYZ"].flatMap(letter => [letter, letter.toLowerCase()]);

const SANITIZE_SCHEMA: SanitizeSchema = {
	tagNames: [
		// Raw-HTML subset (also covers inline markdown output).
		"a",
		"abbr",
		"b",
		"blockquote",
		"br",
		"code",
		"del",
		"details",
		"em",
		"hr",
		"i",
		"ins",
		"kbd",
		"li",
		"mark",
		"ol",
		"p",
		"pre",
		"s",
		"small",
		"span",
		"strong",
		"sub",
		"summary",
		"sup",
		"u",
		"ul",
		// GFM footnotes: `<section data-footnotes class="footnotes">`.
		"section",
		// Markdown/GFM block structure that must survive sanitation.
		"h1",
		"h2",
		"h3",
		"h4",
		"h5",
		"h6",
		"img",
		// GFM task-list checkboxes. rehype-raw runs BEFORE sanitize, so a raw
		// `<input>` in model output also survives — the attribute value pin below
		// is what keeps `type="password"/"file"/"text"` from becoming interactive.
		"input",
		"table",
		"thead",
		"tbody",
		"tr",
		"th",
		"td",
		// A raw `<video src>`/`<audio src>` renders as the chat's own player
		// (MarkdownMedia): only `src` survives, so no autoplay, loop, poster
		// fetch or handler ever reaches the DOM.
		"video",
		"audio",
	],
	attributes: {
		// `id` everywhere it is allowed is clobber-prefixed below. Footnote refs
		// and backrefs carry their GFM markers, an aria label and the reference
		// to the (prefixed) footnote heading.
		a: [
			"href",
			"id",
			"ariaDescribedBy",
			"ariaLabel",
			"dataFootnoteRef",
			"dataFootnoteBackref",
			["className", "data-footnote-backref"],
		],
		abbr: ["title"],
		// `language-*` on code carries the fence's language tag for the Pre swap.
		// Value-checked: raw HTML must not smuggle arbitrary classes (compiled
		// Tailwind utilities like `fixed inset-0` would let model text overlay
		// the whole app). Spans get no className at all — nothing consumes one.
		// The other class pins below are the GFM markers, styled in components.css.
		code: [["className", /^language-[a-zA-Z0-9_-]+$/]],
		h1: ["id"],
		h2: ["id"],
		h3: ["id"],
		h4: ["id"],
		h5: ["id"],
		h6: ["id"],
		img: ["src", "alt", "title"],
		// Value-pinned: only type="checkbox" survives; any other type value is
		// dropped with the attribute. checked/disabled carry the GFM state.
		input: [["type", "checkbox"], "checked", "disabled"],
		li: ["id", "value", ["className", "task-list-item"]],
		ol: ["start", ["className", "contains-task-list"]],
		section: ["dataFootnotes", ["className", "footnotes"]],
		td: ["align"],
		th: ["align"],
		ul: [["className", "contains-task-list"]],
		video: ["src"],
		audio: ["src"],
	},
	// Every id (and the aria references to one) gets this prefix, so model
	// output can never shadow an app element or a `window` global; in-page
	// links resolve it (MarkdownLink), as GitHub's do.
	clobber: ["id", "ariaDescribedBy", "ariaLabelledBy", "name"],
	clobberPrefix: MARKDOWN_ID_PREFIX,
	protocols: {
		// local: is the session's local:// store, resolved by stock through the bridge.
		href: ["http", "https", "mailto", "file", "local", ...WINDOWS_DRIVES],
		// data: keeps inline base64 images; file: is resolved to a workspace /
		// absolute read by the MarkdownImage component (protocol stripped). A
		// Windows drive (`C:\shot.png`) is a path, not a scheme (chat-media.ts
		// `localFilePath`): every drive letter passes too, read as a local file.
		src: ["http", "https", "data", "file", ...WINDOWS_DRIVES],
	},
	// Unknown tags are replaced by their children; these hold code/resources,
	// not prose, so drop their contents too.
	strip: ["script", "style", "iframe", "object", "embed", "title", "textarea"],
};

// Order matters: rehype-raw parses embedded HTML into the tree, headings get
// their ids, rehype-sanitize then filters the whole tree against the strict
// schema (prefixing every id), alerts are marked on the safe tree, and katex
// runs last so its generated MathML is not sanitized away. Fenced code is NOT
// highlighted in this pipeline: the `pre` component swaps every fence for the
// shared CodeBlock (same lazy hljs path as the tool cards), which also owns the
// language badge, copy button, wrap toggle and line-number gutter — one code
// chrome across the whole GUI. Code `language-*` classes survive sanitize for
// that detection.
type RehypePlugin = NonNullable<Options["rehypePlugins"]>[number];

const SANITIZE_STEP: RehypePlugin = [rehypeSanitize, SANITIZE_SCHEMA];

// Footnote ids leave remark-rehype bare (`fn-1`, href `#fn-1`) so sanitize's
// clobber prefix is the only one, as on GitHub: `id="user-content-fn-1"`.
const REMARK_REHYPE_OPTIONS: Options["remarkRehypeOptions"] = { clobberPrefix: "" };

/**
 * Pipeline steps too heavy for startup (rehype-raw pulls parse5; KaTeX is
 * ~500 KB plus its stylesheet): fetched the first time some content looks like
 * it needs them. Until the chunk arrives that content renders without the step
 * — sanitize drops the raw HTML, math shows as its TeX source — and re-renders
 * once it lands. `hint` may over-match (a stray `$` just loads KaTeX early) but
 * must never under-match.
 */
interface LazyRehypeStep {
	hint: RegExp;
	load: () => Promise<RehypePlugin>;
	plugin?: RehypePlugin;
	pending?: Promise<RehypePlugin>;
}

const RAW_HTML_STEP: LazyRehypeStep = {
	hint: /<[A-Za-z!/?]/,
	load: () => import("rehype-raw").then(mod => mod.default),
};
// `$`/`$$` (remark-math), `\(`/`\[` (remarkLatexMath), ```math fences (rehype-katex).
const KATEX_STEP: LazyRehypeStep = {
	hint: /\$|\\[([]|(?:`{3,}|~{3,})[ \t]*math/,
	load: () => import("./markdown-katex").then(mod => mod.default),
};

function loadRehypeStep(step: LazyRehypeStep): Promise<RehypePlugin> {
	step.pending ??= step.load().then(
		plugin => {
			step.plugin = plugin;
			return plugin;
		},
		(error: unknown) => {
			step.pending = undefined; // let the next renderer that needs it retry
			throw error;
		},
	);
	return step.pending;
}

/** The step's plugin once loaded; starts the load when `content` needs it. */
function useLazyRehypeStep(step: LazyRehypeStep, content: string): RehypePlugin | undefined {
	const needed = step.plugin === undefined && step.hint.test(content);
	const [, setLoaded] = useState(false);
	useEffect(() => {
		if (!needed) return;
		let live = true;
		loadRehypeStep(step).then(
			() => live && setLoaded(true),
			// A failed chunk load keeps the readable fallback (TeX source / no HTML).
			() => {},
		);
		return () => {
			live = false;
		};
	}, [needed, step]);
	return step.plugin;
}

/** Load every lazy pipeline step now — for callers that render synchronously (SSR/tests). */
export function preloadMarkdownPipeline(): Promise<unknown> {
	return Promise.all([loadRehypeStep(RAW_HTML_STEP), loadRehypeStep(KATEX_STEP)]);
}

// react-markdown's defaultUrlTransform blanks data:/file: URLs even when the
// sanitize schema allows them. Images need both (inline base64, local files
// resolved via IPC), so let image-bearing protocols through for <img src> and
// defer to the default everywhere else.
const URL_TRANSFORM: NonNullable<Options["urlTransform"]> = (url, key, node) => {
	const tag = node?.tagName;
	if (key === "src" && tag === "img" && (/^(data|blob|file):/i.test(url) || WINDOWS_DRIVE_PATH.test(url))) return url;
	if (key === "src" && (tag === "video" || tag === "audio") && (/^file:/i.test(url) || WINDOWS_DRIVE_PATH.test(url)))
		return url;
	if (key === "href" && tag === "a") {
		if (/^(file|local):/i.test(url)) return url;
		// Keep a raw drive link clickable through the local file handler. Never emit a custom scheme.
		if (WINDOWS_DRIVE_PATH.test(url)) return `file:///${url.replace(/\\|%5c|%2f/gi, "/")}`;
	}
	return defaultUrlTransform(url);
};

/**
 * The element an in-page `#fragment` names: the prefixed id (sanitize's
 * clobber prefix), looked up in the same message first, then the turn, then
 * the session pane — every reply numbers its own footnotes from 1.
 */
function fragmentTarget(from: Element, fragment: string): HTMLElement | null {
	let id = fragment;
	try {
		id = decodeURIComponent(fragment);
	} catch {
		// A stray `%` stays literal.
	}
	if (!id) return null;
	const prefixed = id.startsWith(MARKDOWN_ID_PREFIX) ? id : `${MARKDOWN_ID_PREFIX}${id}`;
	const selector = `[id="${prefixed.replace(/["\\]/g, "\\$&")}"]`;
	for (const scope of [
		from.closest(".markdown-body"),
		from.closest(".omp-assistant-turn"),
		from.closest(".omp-session-pane"),
		from.ownerDocument,
	]) {
		const target = scope?.querySelector<HTMLElement>(selector);
		if (target) return target;
	}
	return null;
}

function scrollToFragment(from: Element, fragment: string): void {
	const target = fragmentTarget(from, fragment);
	if (!target) return;
	const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
	target.scrollIntoView({ block: "start", behavior: reduced ? "auto" : "smooth" });
	// Keyboard and screen-reader users land where the eye does.
	if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
	target.focus({ preventScroll: true });
}

function containsImage(child: ReactNode): boolean {
	if (Array.isArray(child)) return child.some(containsImage);
	return (
		isValidElement<{ children?: ReactNode }>(child) &&
		(child.type === MarkdownImage || containsImage(child.props.children))
	);
}

/**
 * Every markdown link: `#fragment` scrolls within the transcript, `local://`
 * opens the session file stock resolves, a file path opens the preview, and
 * web and mail links go to the system (main admits only http(s) and mailto).
 */
function MarkdownLink({ href, children, node: _node, ...props }: ComponentPropsWithoutRef<"a"> & ExtraProps) {
	const t = useT();
	const rpc = useTabRpc();
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const linkMenu = useLinkMenu(tabId);
	const openLink = useFileLink();
	const workspace = useWorkspaceAccess();
	// Auto-linked paths have no href. Leave those as text before PathMentionLink tries to verify them.
	if (!workspace && (!href || (!/^(#|mailto:)/i.test(href) && !isExternalWebUrl(href)))) return <>{children}</>;
	const mentionedPath = (props as Record<string, unknown>)["data-path"];
	if (typeof mentionedPath === "string" && !href)
		return (
			<PathMentionLink
				className="text-[var(--sc-md-link)] underline decoration-[var(--sc-md-link-url)] hover:decoration-[var(--sc-md-link)]"
				line={Number((props as Record<string, unknown>)["data-line"]) || undefined}
				path={mentionedPath}
			>
				{children}
			</PathMentionLink>
		);
	const onClick = (event: MouseEvent<HTMLAnchorElement>) => {
		if (!href) return;
		event.preventDefault();
		if (href.startsWith("#")) {
			scrollToFragment(event.currentTarget, href.slice(1));
			return;
		}
		if (/^local:/i.test(href)) {
			const failed = (error: unknown) => toastError({ title: t("markdown.localLinkFailed", { url: href }), error });
			rpc.resolveLocalUrl(href).then(response => {
				const path = response.success ? (response.data as { path?: unknown } | undefined)?.path : undefined;
				if (typeof path === "string") openLink(path, false);
				else failed(new Error(response.success ? "no path" : response.error));
			}, failed);
			return;
		}
		const filePath = localFilePath(href);
		if (filePath) {
			const location = pathLocation(filePath, href);
			void openLocalPath(location.path, tabId, location.line, openLink);
			return;
		}
		// Settings › General › "Open links in Preview": a web link reuses the side
		// panel's Preview (the next link replaces the page); ⌘/Ctrl-click still
		// goes to the browser.
		const ui = useUiStore.getState();
		if (workspace && ui.linkPreview && /^https?:\/\//i.test(href) && !event.metaKey && !event.ctrlKey)
			ui.openPreview(href);
		else openExternal(href);
	};
	// Web, mail and local-file links get the link menu; `#fragment` and `local://` keep none.
	const onContextMenu = (event: MouseEvent<HTMLAnchorElement>) => {
		if (!href || href.startsWith("#") || /^local:/i.test(href)) return;
		const filePath = localFilePath(href);
		if (!filePath) {
			linkMenu.onContextMenu(event, { kind: "web", url: href });
			return;
		}
		const location = pathLocation(filePath, href);
		linkMenu.onContextMenu(
			event,
			verifyPath(location.path, tabId).then(kind =>
				kind === "missing" ? null : { kind: "path", ...location, dir: kind === "dir" },
			),
		);
	};
	// An image has its own zoom button (a remote image its own link). Keep the destination
	// beside it, so even clicks in the portalled viewer never bubble through an anchor.
	const pictures: ReactNode[] = [];
	let label = children;
	if (containsImage(children)) {
		const words: ReactNode[] = [];
		for (const child of Children.toArray(children)) {
			if (containsImage(child)) pictures.push(child);
			else words.push(child);
		}
		label = textOf(words).trim() ? words : href;
	}
	return (
		<>
			{pictures}
			{/* Hover or keyboard focus shows what the link points to (a GitHub issue or PR, a web page's own words). */}
			<LinkPeek href={href}>
				<a
					{...props}
					href={href || undefined}
					onClick={onClick}
					onContextMenu={onContextMenu}
					className="text-[var(--sc-md-link)] underline decoration-[var(--sc-md-link-url)] hover:decoration-[var(--sc-md-link)]"
				>
					{label}
				</a>
			</LinkPeek>
			{linkMenu.menu}
		</>
	);
}

function StyledTable({ children, ...props }: ComponentPropsWithoutRef<"table">) {
	return (
		<div className="overflow-x-auto my-2">
			<table {...props} className="w-full border-collapse text-sm">
				{children}
			</table>
		</div>
	);
}

type CellNode = { type: string; value?: string; children?: CellNode[] };

function cellText(node: CellNode | undefined): string {
	if (!node) return "";
	if (node.type === "text") return node.value ?? "";
	return (node.children ?? []).map(cellText).join("");
}

/** Roughly how many Latin letters wide the text draws: a Hangul, kana, CJK or emoji character takes two. */
function textColumns(text: string): number {
	let columns = 0;
	for (const char of text) columns += (char.codePointAt(0) ?? 0) >= 0x1100 ? 2 : 1;
	return columns;
}

/** At most this many columns is `short`: about the 7 em a phone's cell is otherwise kept to, so it is no wider. */
const SHORT_CELL_COLUMNS = 12;

/**
 * A cell says how much text it holds, so a phone's narrow column keeps a cell of prose wide enough to read in two or
 * three lines (components.css) and the table scrolls sideways instead of growing each row tall, while a cell of a
 * word or two takes only its own width.
 */
function TableCell({ node, ...props }: ComponentPropsWithoutRef<"td"> & { node?: CellNode }) {
	const columns = textColumns(cellText(node));
	const size = columns >= 60 ? "prose" : columns >= 24 ? "long" : columns <= SHORT_CELL_COLUMNS ? "short" : undefined;
	return <td {...props} data-cell-text={size} />;
}

/**
 * The MarkdownRenderer `streaming` prop → Pre: null for finished source. While streaming, fences stay plain until
 * complete, and the one the source ends inside (from `openFence`, the offset `openFenceStart` gives) is a light block.
 */
const MarkdownStreaming = createContext<{ openFence: number | null } | null>(null);

const MERMAID_CLASS = /(?:^|\s)language-mermaid(?:\s|$)/;

/** Plain-text content of a rendered node (fences reach Pre unhighlighted). */
function textOf(node: ReactNode): string {
	if (node == null || typeof node === "boolean") return "";
	if (typeof node === "string" || typeof node === "number") return String(node);
	if (Array.isArray(node)) return node.map(textOf).join("");
	if (isValidElement<{ children?: ReactNode }>(node)) return textOf(node.props.children);
	return "";
}

function H1({ children, ...props }: ComponentPropsWithoutRef<"h1">) {
	return (
		<h1 {...props} className="text-xl font-bold mt-4 mb-2 text-[var(--sc-md-heading)]">
			{children}
		</h1>
	);
}

function H2({ children, ...props }: ComponentPropsWithoutRef<"h2">) {
	return (
		<h2 {...props} className="text-lg font-bold mt-3 mb-2 text-[var(--sc-md-heading)]">
			{children}
		</h2>
	);
}

function H3({ children, ...props }: ComponentPropsWithoutRef<"h3">) {
	return (
		<h3 {...props} className="text-base font-semibold mt-3 mb-1 text-[var(--sc-md-heading)]">
			{children}
		</h3>
	);
}

const ALERT_ICONS: Record<MarkdownAlertKind, LucideIcon> = {
	note: Info,
	tip: Lightbulb,
	important: MessageSquareWarning,
	warning: TriangleAlert,
	caution: OctagonAlert,
};

/**
 * A quote, or a GitHub alert (`> [!NOTE]`, marked by rehypeAlerts): the
 * state color sits only on its rule and label; the body reads as prose.
 */
function Blockquote({ children, node: _node, ...props }: ComponentPropsWithoutRef<"blockquote"> & { node?: unknown }) {
	const t = useT();
	const alert = (props as Record<string, unknown>)["data-alert"];
	if (isMarkdownAlertKind(alert)) {
		const Icon = ALERT_ICONS[alert];
		return (
			<blockquote {...props} className="omp-md-alert">
				<p className="omp-md-alert-title" data-alert-title>
					<Icon aria-hidden className="size-[1.05em] shrink-0" />
					{t(`markdown.alert.${alert}`)}
				</p>
				{children}
			</blockquote>
		);
	}
	return (
		<blockquote {...props} className="border-l-2 border-[var(--sc-md-quote-border)] pl-3 text-[var(--sc-md-quote)]">
			{children}
		</blockquote>
	);
}

function Hr(props: ComponentPropsWithoutRef<"hr">) {
	return <hr {...props} className="border-[var(--sc-md-hr)] my-4" />;
}

function Li({ children, className, node: _node, ...props }: ComponentPropsWithoutRef<"li"> & { node?: unknown }) {
	// `task-list-item` (GFM, sanitize-pinned) trades the bullet for its checkbox in components.css.
	return (
		<li {...props} className={cx("ml-4 [&::marker]:text-[var(--sc-md-list-bullet)]", className)}>
			{children}
		</li>
	);
}

/** A ```mermaid fence: the diagram (zoomable), with its source one switch away. */
function MermaidFence({ code, showLineNumbers }: { code: string; showLineNumbers: boolean }) {
	return (
		<MermaidBlock
			className="my-2"
			code={code}
			maxHeightClass={PREVIEW_SCROLL_CODE}
			showLineNumbers={showLineNumbers}
		/>
	);
}

const FENCE_LANGUAGE_RE = /(?:^|\s)language-(\S+)/;

function Pre({
	children,
	node,
}: ComponentPropsWithoutRef<"pre"> & { node?: { position?: { start?: { offset?: number } } } }) {
	const showLineNumbers = useCodeLineNumbers();
	const live = useContext(MarkdownStreaming);
	const streaming = live !== null;
	// Every fence renders through the shared CodeBlock: same language badge,
	// copy button, gutter, and lazy highlighting as the tool cards. The fence's
	// trailing newline never paints a visible line — strip it.
	const codeClass =
		isValidElement<{ className?: unknown }>(children) && typeof children.props.className === "string"
			? children.props.className
			: "";
	const language = FENCE_LANGUAGE_RE.exec(codeClass)?.[1] ?? "plaintext";
	const code = textOf(children).replace(/\n$/, "");
	// The fence the stream ends inside changes with every chunk: plain text in a light block until it closes. A fence
	// with no source position (none is expected) counts as open, the cheaper side.
	const start = node?.position?.start?.offset;
	if (live?.openFence != null && (start === undefined || start >= live.openFence)) {
		return (
			<StreamingCodeBlock className="my-2" code={code} language={language} maxHeightClass={PREVIEW_SCROLL_CODE} />
		);
	}
	if (!streaming) {
		// A mermaid fence draws its diagram with its own chrome, not boxed like code.
		if (MERMAID_CLASS.test(codeClass)) return <MermaidFence code={code} showLineNumbers={showLineNumbers} />;
		// ```svg (any case, as stock's TUI matches it) draws the figure; source
		// that does not parse yet stays code until it does.
		if (language.toLowerCase() === "svg") {
			return (
				<SvgBlock
					code={code}
					showLineNumbers={showLineNumbers}
					maxHeightClass={PREVIEW_SCROLL_CODE}
					className="my-2"
				/>
			);
		}
	}
	return (
		<SharedCodeBlock
			chrome="reply"
			code={code}
			language={language}
			showLineNumbers={showLineNumbers}
			maxHeightClass={PREVIEW_SCROLL_CODE}
			className="my-2"
			// An unlabeled fence is plain text, as in stock's TUI: no hljs guess.
			guessLanguage={false}
			highlight={!streaming}
			showWrap
			showRun={!streaming}
		/>
	);
}

function TaskCheckbox({ type: _type, ...props }: ComponentPropsWithoutRef<"input">) {
	// The checkbox state comes from model output — there is nowhere a click
	// could be stored. Force the readonly form regardless of what the input
	// carried (second layer on top of the sanitize value pin).
	return <Checkbox {...props} disabled readOnly tabIndex={-1} />;
}

const COMPONENTS: Components = {
	...markdownElements,
	a: MarkdownLink,
	table: StyledTable,
	td: TableCell,
	h1: H1,
	h2: H2,
	h3: H3,
	blockquote: Blockquote,
	hr: Hr,
	li: Li,
	pre: Pre,
	input: TaskCheckbox,
};

/**
 * Rendered markdown by pipeline and source, most recent last. A history page
 * mounts its replies in the commit that shows it; `prewarmMarkdown` renders the
 * ones that commit will need in an earlier, idle task, so the commit reuses them.
 */
// A private image can put a multi-megabyte data URL in the source of just one reply.
const rendered = new LruCache<ReactElement>(64, 16 * 1024 * 1024);

let fadingComponents: Components | undefined;

function buildMarkdown(
	content: string,
	userText: boolean,
	rawHtml: RehypePlugin | undefined,
	katex: RehypePlugin | undefined,
	fadeFrom?: number,
	fadeHold?: WordFadeHold,
	marks?: MarkdownMarks,
): ReactElement {
	const wordFade = fadeFrom === undefined ? undefined : currentWordFade();
	if (wordFade) fadingComponents ??= { ...COMPONENTS, span: wordFade.MarkdownWords };
	const fading = wordFade && fadingComponents ? fadingComponents : COMPONENTS;
	// react-markdown's component is a plain function of its props: calling it keeps the
	// element tree it returns, which every later mount of the same source reuses.
	return ReactMarkdown({
		children: content,
		remarkPlugins: (userText ? REMARK_PLUGINS_USER_TEXT : REMARK_PLUGINS).concat(marks?.remark ?? []),
		remarkRehypeOptions: REMARK_REHYPE_OPTIONS,
		rehypePlugins: [
			...(rawHtml ? [rawHtml] : []),
			rehypeHeadingIds,
			SANITIZE_STEP,
			rehypeAlerts,
			rehypeLocalPaths,
			...(katex ? [katex] : []),
			...(marks?.rehype ? [marks.rehype] : []),
			...(fadeFrom === undefined || !wordFade ? [] : [() => wordFade.rehypeWordFade(fadeFrom, fadeHold)]),
		],
		components: marks ? { ...fading, ...marks.components } : fading,
		urlTransform: URL_TRANSFORM,
	});
}

function renderMarkdown(
	content: string,
	userText: boolean,
	rawHtml: RehypePlugin | undefined,
	katex: RehypePlugin | undefined,
	marks?: MarkdownMarks,
): ReactElement {
	const key = `${userText ? "u" : "-"}${rawHtml ? "h" : "-"}${katex ? "k" : "-"}${marks ? `${marks.key}\0` : ""}${content}`;
	const cached = rendered.get(key);
	if (cached) return cached;
	const element = buildMarkdown(content, userText, rawHtml, katex, undefined, undefined, marks);
	rendered.set(key, element, key.length);
	return element;
}

/** Render `content` now, with the pipeline steps loaded so far, for a `MarkdownRenderer` about to mount. */
export function prewarmMarkdown(content: string): void {
	renderMarkdown(content, false, RAW_HTML_STEP.plugin, KATEX_STEP.plugin);
}

/**
 * Renders markdown content with GFM, a sanitized raw-HTML subset, KaTeX math,
 * and syntax highlighting. Memoized: re-parses only when `content` changes
 * (or a lazy pipeline step it needs finishes loading).
 */
export function MarkdownContent({
	content,
	codeLineNumbers,
	userText = false,
	streaming = false,
	fadeFrom,
	fadeHold,
	marks,
}: MarkdownRendererProps) {
	// A prompt's tags are shown as typed: the raw-HTML parser never loads for it.
	const rawHtml = useLazyRehypeStep(RAW_HTML_STEP, userText ? "" : content);
	const katex = useLazyRehypeStep(KATEX_STEP, content);
	// A streaming tail changes every frame: its renders would only evict the
	// cached history replies, so it builds outside the cache.
	const fade = streaming ? fadeFrom : undefined;
	const openFence = useMemo(() => (streaming ? openFenceStart(content) : null), [streaming, content]);
	const live = useMemo(() => (streaming ? { openFence } : null), [streaming, openFence]);
	const holdFrom = fadeHold?.from;
	const holdTo = fadeHold?.to;
	const element = useMemo(
		() =>
			streaming
				? buildMarkdown(
						content,
						userText,
						userText ? undefined : rawHtml,
						katex,
						fade,
						holdFrom === undefined || holdTo === undefined ? undefined : { from: holdFrom, to: holdTo },
						marks,
					)
				: renderMarkdown(content, userText, userText ? undefined : rawHtml, katex, marks),
		[content, userText, rawHtml, katex, streaming, fade, holdFrom, holdTo, marks],
	);
	return (
		<MarkdownStreaming.Provider value={live}>
			<CodeLineNumbersOverride.Provider value={codeLineNumbers}>{element}</CodeLineNumbersOverride.Provider>
		</MarkdownStreaming.Provider>
	);
}
