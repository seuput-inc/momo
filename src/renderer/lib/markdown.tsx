import type { ElementContent, Element as HastElement } from "hast";
import { Film, ImageIcon } from "lucide-react";
import {
	type ComponentPropsWithoutRef,
	createContext,
	useContext,
	useEffect,
	useEffectEvent,
	useRef,
	useState,
	useSyncExternalStore,
} from "react";
import type { Components, ExtraProps } from "react-markdown";
import { ZoomableImage } from "../components/common/ZoomableImage";
import { chatMediaKind, chatReferenceKind, fileUrlPath } from "../components/tools/media/chat-media";
import { FileCard } from "../components/tools/media/FileCard";
import { ChatMedia } from "../components/tools/media/ToolMedia";
import { useNearViewport } from "../hooks/use-near-viewport";
import { useTabFiles } from "../hooks/use-tab-files";
import { useWorkspaceAccess } from "../stores/session-runtime-context";
import { saveGuiPreference } from "./display-preferences";
import { useT } from "./i18n";
import { isExternalWebUrl, openExternal } from "./open-external";
import { PREVIEW_HEIGHT_LG } from "./preview";

// Keep the public entry point stable. A plain chat only uses the loader. The pipeline and rich cards also
// import the media elements below. Keep this module free of import-time effects (electron.vite.config.ts).
export {
	loadWordFade,
	MarkdownRenderer,
	preloadMarkdownPipeline,
	preloadRestoredMarkdown,
	prewarmMarkdown,
	useMarkdownReady,
} from "./markdown-loader";
export type { MarkdownMarks } from "./markdown-pipeline";

// ── codeLineNumbers pref (GUI prefs file, NOT zustand) ─────────────────────
// Module snapshot hydrated lazily from window.omp.prefs when the first code
// block mounts; Settings writes go through setCodeLineNumbersPref, which
// flips every mounted block live without re-parsing markdown. SSR never runs
// subscriptions, so tests drive rendering via the MarkdownRenderer
// `codeLineNumbers` prop (the server snapshot below is always off).
let codeLineNumbersSnapshot = false;
let codeLineNumbersHydrated = false;
let codeLineNumbersVersion = 0;
const codeLineNumbersListeners = new Set<() => void>();

function setCodeLineNumbersSnapshot(next: boolean): void {
	if (codeLineNumbersSnapshot === next) return;
	codeLineNumbersSnapshot = next;
	for (const listener of codeLineNumbersListeners) listener();
}

function subscribeCodeLineNumbers(listener: () => void): () => void {
	codeLineNumbersListeners.add(listener);
	if (!codeLineNumbersHydrated) {
		codeLineNumbersHydrated = true;
		const version = codeLineNumbersVersion;
		try {
			void window.omp.prefs
				.get("codeLineNumbers")
				.then(value => {
					if (version === codeLineNumbersVersion) setCodeLineNumbersSnapshot(value === true);
				})
				.catch(() => {});
		} catch {
			// prefs IPC unavailable (tests, storybook) — default off.
		}
	}
	return () => {
		codeLineNumbersListeners.delete(listener);
	};
}

/** Settings GUI-tab write path: flip every mounted code block live + persist. */
export async function setCodeLineNumbersPref(next: boolean): Promise<boolean> {
	return saveGuiPreference("codeLineNumbers", next, () => {
		codeLineNumbersVersion++;
		codeLineNumbersHydrated = true;
		setCodeLineNumbersSnapshot(next);
	});
}

/** MarkdownRenderer prop → Pre, threading around the static components map. */
export const CodeLineNumbersOverride = createContext<boolean | undefined>(undefined);

export function useCodeLineNumbers(): boolean {
	const override = useContext(CodeLineNumbersOverride);
	const pref = useSyncExternalStore(
		subscribeCodeLineNumbers,
		() => codeLineNumbersSnapshot,
		() => false,
	);
	return override ?? pref;
}

function CodeBlock({
	className,
	children,
	node: _node,
	...props
}: ComponentPropsWithoutRef<"code"> & { node?: unknown }) {
	// Fenced (className-carrying) code reaches here only as Pre's child — Pre
	// swaps the wrapper for the shared CodeBlock chrome and reads the language
	// off this className, so keep it intact and unstyled.
	if (className) {
		return (
			<code {...props} className={className}>
				{children}
			</code>
		);
	}
	return (
		<code
			{...props}
			className="px-1 py-0.5 rounded bg-[var(--sc-surface-elevated)] text-[var(--sc-md-code)] font-mono text-[0.9em]"
		>
			{children}
		</code>
	);
}

// ── Markdown images ─────────────────────────────────────────────────────────
// Model output references images three ways: remote URLs, inline data: URLs,
// and local paths (screenshots, generated images) that the browser cannot
// resolve from the bundle origin. Local paths go through the fs:read-image IPC
// (sniffed mime + size cap) and come back as data URLs. Remote URLs are never
// fetched automatically: an `<img>` is a silent outbound request that leaks the
// viewer's IP and reading to whoever the model named, and CSP blocks it anyway,
// so they render as an explicit link the user chooses to open.

export type MarkdownImageSrc =
	| { kind: "direct"; src: string }
	| { kind: "remote"; src: string }
	| { kind: "local"; path: string }
	| { kind: "none" };

/** Classifies an <img> src after sanitize: inline image, remote URL, local path, or unusable. */
export function classifyImageSrc(src: string | undefined): MarkdownImageSrc {
	if (!src) return { kind: "none" };
	if (src.startsWith("data:") || src.startsWith("blob:")) return { kind: "direct", src };
	if (/^https?:\/\//i.test(src)) return { kind: "remote", src };
	if (src.startsWith("//")) return { kind: "remote", src: `https:${src}` };
	// A file URI may carry a Windows drive after its leading slash. Only the
	// empty authority and localhost name a file on the session's host.
	if (/^file:/i.test(src) && !/^file:\/\/(?:localhost)?\//i.test(src)) return { kind: "none" };
	// Bare paths — absolute (/…, ~\…, C:\…), relative (./…, ../…), or plain
	// filenames — all resolve through the workspace/absolute read, decoded as a
	// file URL's path is: Markdown percent-encodes a destination (`C:\a b.png`
	// arrives as `C:%5Ca%20b.png`).
	// A cache suffix belongs to the URL of a picture. Other consumers (notably Model3D)
	// require the literal path to end in their file suffix.
	const bare = src.replace(/[?#].*$/, "");
	const path = fileUrlPath(bare !== src && chatReferenceKind(bare) === "image" ? bare : src);
	if (/^[\\/]{2}/.test(path)) return { kind: "none" };
	return { kind: "local", path };
}

const MARKDOWN_IMAGE_CLASS = `my-1 ${PREVIEW_HEIGHT_LG} max-w-full rounded-(--sc-radius-md) border border-[var(--sc-line)] object-contain`;
/**
 * A reply's picture written beside text (`**Title**⏎![shot](a.png)`, or inside a list item) is a row of its own
 * under that text, at the column's left edge: as an inline box it sat to the right of the words before it, a large
 * picture hanging off a short title (#380). components.css `.omp-md-image` lays it out.
 */
const MARKDOWN_IMAGE_ROW_CLASS = "omp-md-image";

/** What a local picture's read gave: its data URL (a small copy of a large file), false when it failed; absent while it runs. */
type ImageRead = { src: string; reduced: boolean } | false;
type ImageReads = ReadonlyMap<string, ImageRead>;

/** A snapshot can paint before the phone reconnects or the host binds the tab on its new link.
 * Keep successful pictures in place across either transition and retry only missing ones.
 * A2UI's ImageCompare reads its two through it too. */
export function useImageReads(paths: readonly string[], near: boolean): ImageReads {
	const { tabId, device, waiting } = useTabFiles();
	const workspace = useWorkspaceAccess();
	const key = JSON.stringify([tabId, device, paths]);
	const [state, setState] = useState<{ key: string; reads: ImageReads }>(() => ({ key, reads: new Map() }));
	const reads = state.key === key ? state.reads : new Map<string, ImageRead>();
	const missing = useEffectEvent(() => [...new Set(paths)].filter(path => !reads.get(path)));
	useEffect(() => {
		if (!workspace || !near || waiting) return;
		let cancelled = false;
		for (const path of missing()) {
			window.omp.fs
				.readImage(path, tabId, true)
				.then(
					result =>
						result.ok && result.dataUrl ? { src: result.dataUrl, reduced: result.reduced === true } : false,
					() => false as const,
				)
				.then(read => {
					if (cancelled) return;
					setState(current => ({
						key,
						reads: new Map(current.key === key ? current.reads : undefined).set(path, read),
					}));
				});
		}
		return () => {
			cancelled = true;
		};
	}, [key, tabId, waiting, near, workspace]);
	return reads;
}

function MarkdownImageFallback({
	alt,
	path,
	failed,
	ref,
}: {
	alt: string;
	path?: string;
	failed?: boolean;
	ref?: React.Ref<HTMLSpanElement>;
}) {
	const t = useT();
	return (
		<span
			ref={ref}
			title={path}
			className="omp-md-image-chip my-1 inline-flex max-w-full items-center gap-1.5 rounded-(--sc-radius-md) border border-[var(--sc-line)] px-2 py-1 text-omp-md text-[var(--sc-text-muted)]"
		>
			<span className="truncate">{alt || path || t("tools.image.alt")}</span>
			{/* The path gives way first (it is in the tooltip); the reason stays whole on one line. */}
			{alt && path && <span className="min-w-0 shrink-[4] truncate font-mono text-omp-xs">{path}</span>}
			{failed && <span className="shrink-0 whitespace-nowrap text-omp-xs">{t("markdown.imageFailed")}</span>}
		</span>
	);
}

/**
 * A remote image or media file is never fetched: the request would leak this
 * viewer's IP and reading to the host the model named. The source stays one
 * explicit click away.
 */
function RemoteMarkdownImage({ src, alt, media }: { src: string; alt: string; media?: boolean }) {
	const t = useT();
	if (!useWorkspaceAccess() && !isExternalWebUrl(src)) return <MarkdownImageFallback alt={alt} path={src} />;
	return (
		<span
			title={src}
			className="my-1 inline-flex max-w-full items-center gap-1.5 rounded-(--sc-radius-md) border border-[var(--sc-line)] px-2 py-1 text-omp-md text-[var(--sc-text-subtle)]"
		>
			{media ? (
				<Film className="size-(--sc-icon-sm) shrink-0" aria-hidden />
			) : (
				<ImageIcon className="size-(--sc-icon-sm) shrink-0" aria-hidden />
			)}
			<span className="truncate">{alt || t(media ? "markdown.remoteMedia" : "markdown.remoteImage")}</span>
			<a
				href={src}
				onClick={event => {
					event.preventDefault();
					openExternal(src);
				}}
				className="shrink-0 truncate text-[var(--sc-md-link)] underline decoration-[var(--sc-md-link-url)] hover:decoration-[var(--sc-md-link)]"
			>
				{t("markdown.remoteImageOpen")}
			</a>
		</span>
	);
}

/** Even a file with an image signature can be truncated or unsupported by the webview. */
function LoadedMarkdownImage({
	caption,
	...props
}: ComponentPropsWithoutRef<typeof ZoomableImage> & { caption?: string }) {
	const [failed, setFailed] = useState<string>();
	return failed === props.src ? (
		<MarkdownImageFallback failed alt={props.alt} path={props.path} />
	) : (
		<>
			<ZoomableImage decoding="async" loading="lazy" {...props} viewport onError={() => setFailed(props.src)} />
			{caption && <figcaption>{caption}</figcaption>}
		</>
	);
}

type ThumbnailStyle = Pick<ComponentPropsWithoutRef<typeof ZoomableImage>, "className" | "thumbClassName">;

function LocalMarkdownImage({
	path,
	alt,
	title,
	thumbnail,
}: {
	path: string;
	alt: string;
	title?: string;
	thumbnail?: ThumbnailStyle;
}) {
	const chip = useRef<HTMLSpanElement>(null);
	const near = useNearViewport(chip, { settleMs: 80 });
	const read = useImageReads([path], near).get(path);
	if (!read) return <MarkdownImageFallback ref={chip} alt={alt} path={path} failed={read === false} />;
	return (
		<LoadedMarkdownImage
			{...read}
			path={path}
			alt={alt}
			title={title ?? alt}
			className={MARKDOWN_IMAGE_CLASS}
			thumbClassName={MARKDOWN_IMAGE_ROW_CLASS}
			{...thumbnail}
		/>
	);
}

/** A picture of a figure paragraph: inline data, or a local file read like any reply picture. */
interface FigureImage {
	alt: string;
	title?: string;
	source: { kind: "direct"; src: string } | { kind: "local"; path: string };
}

/** A local file `![…](path)` shows as a block of its own (a media player, a document's card) rather than a picture. */
function isBlockFile(path: string): boolean {
	return chatMediaKind(path) !== null || (chatReferenceKind(path) ?? "image") !== "image";
}

/** Whether `child` renders as a block (a player or a document card from `![…]`, `<video>` or `<audio>`), which a `<p>` cannot hold. */
function rendersAsBlock(child: ElementContent): boolean {
	if (child.type !== "element" || !["img", "video", "audio"].includes(child.tagName)) return false;
	const { src } = child.properties;
	const classified = classifyImageSrc(typeof src === "string" ? src : undefined);
	return classified.kind === "local" && (child.tagName !== "img" || isBlockFile(classified.path));
}

/**
 * The pictures of a paragraph that holds only pictures (the line breaks between them aside), or null. Such a
 * paragraph is a figure row: each picture large, its alt text its caption, side by side while the column has room
 * (a before/after pair, a gallery) and stacked on a narrow one. A media file, a document or a remote URL in it leaves
 * the paragraph as written.
 */
function figureImages(node: HastElement | undefined): FigureImage[] | null {
	if (!node) return null;
	const images: FigureImage[] = [];
	for (const child of node.children) {
		if (child.type === "text" && child.value.trim() === "") continue;
		if (child.type === "element" && child.tagName === "br") continue;
		if (child.type !== "element" || child.tagName !== "img") return null;
		const { src, alt, title } = child.properties;
		const classified = classifyImageSrc(typeof src === "string" ? src : undefined);
		const caption = { alt: typeof alt === "string" ? alt : "", title: typeof title === "string" ? title : undefined };
		if (classified.kind === "direct" || (classified.kind === "local" && !isBlockFile(classified.path)))
			images.push({ ...caption, source: classified });
		else return null;
	}
	return images.length > 0 ? images : null;
}

function FigureRow({ images }: { images: readonly FigureImage[] }) {
	const row = useRef<HTMLDivElement>(null);
	const near = useNearViewport(row, { settleMs: 80 });
	const reads = useImageReads(
		images.flatMap(image => (image.source.kind === "local" ? [image.source.path] : [])),
		near,
	);
	return (
		<div ref={row} className="omp-md-figures" data-figure-row={images.length}>
			{images.map((image, index) => {
				const { source } = image;
				const path = source.kind === "local" ? source.path : undefined;
				const read = source.kind === "local" ? reads.get(source.path) : { src: source.src };
				return (
					<figure className="omp-md-figure" key={index}>
						{read ? (
							<LoadedMarkdownImage
								alt={image.alt}
								caption={image.alt}
								className="omp-md-figure-image"
								path={path}
								{...read}
								thumbClassName="block w-full"
								title={image.title ?? image.alt}
							/>
						) : (
							<MarkdownImageFallback alt={image.alt} path={path} failed={read === false} />
						)}
					</figure>
				);
			})}
		</div>
	);
}

function Paragraph({ node, ...props }: ComponentPropsWithoutRef<"p"> & ExtraProps) {
	const images = figureImages(node);
	if (images) return <FigureRow images={images} />;
	// A player or a document card is a block: inside a <p> the browser would end the paragraph before it.
	return node?.children.some(rendersAsBlock) ? <div className="omp-md-p" {...props} /> : <p {...props} />;
}

export function MarkdownImage({
	src,
	alt,
	title,
	thumbnail,
	...props
}: ComponentPropsWithoutRef<"img"> & { thumbnail?: ThumbnailStyle }) {
	const classified = classifyImageSrc(typeof src === "string" ? src : undefined);
	const altText = typeof alt === "string" ? alt : "";
	if (classified.kind === "none") return <MarkdownImageFallback failed alt={altText} />;
	if (classified.kind === "local") {
		// `![demo](out/demo.mp4)` asks for the file in place: a player, or a
		// document's chip — never an image read that can only fail.
		const media = chatMediaKind(classified.path);
		if (media) return <ChatMedia kind={media} label={altText || undefined} path={classified.path} />;
		const fileKind = chatReferenceKind(classified.path);
		if (fileKind && fileKind !== "image") return <FileCard label={altText || undefined} path={classified.path} />;
		return (
			<LocalMarkdownImage
				path={classified.path}
				thumbnail={thumbnail}
				alt={altText}
				title={typeof title === "string" ? title : undefined}
			/>
		);
	}
	if (classified.kind === "remote") return <RemoteMarkdownImage src={classified.src} alt={altText} />;
	return (
		<LoadedMarkdownImage
			{...props}
			src={classified.src}
			alt={altText}
			title={title}
			className={MARKDOWN_IMAGE_CLASS}
			thumbClassName={MARKDOWN_IMAGE_ROW_CLASS}
			{...thumbnail}
		/>
	);
}

/**
 * Raw `<video src>`/`<audio src>` in model output (only `src` survives
 * sanitize): a local file plays in the chat's own player; a remote one stays a
 * link; inline data has no safe player (CSP `media-src` takes blobs only).
 */
function MarkdownMedia({ src, kind }: { src: unknown; kind: "video" | "audio" }) {
	const classified = classifyImageSrc(typeof src === "string" ? src : undefined);
	if (classified.kind === "local") return <ChatMedia kind={kind} path={classified.path} />;
	if (classified.kind === "remote") return <RemoteMarkdownImage media src={classified.src} alt="" />;
	return null;
}

export const markdownElements: Components = {
	p: Paragraph,
	code: CodeBlock,
	img: MarkdownImage,
	video: ({ src }) => <MarkdownMedia kind="video" src={src} />,
	audio: ({ src }) => <MarkdownMedia kind="audio" src={src} />,
};
