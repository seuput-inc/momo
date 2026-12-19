/**
 * Momo's `Model3D` component (a2ui-catalog.json): a frame the person looks one 3D model over in (glTF, OBJ, FBX, STL,
 * PLY, COLLADA). This view is the light part, drawn with the rest of the catalog; the viewer and three.js are their
 * own chunk (model3d/Model3DViewer.tsx), asked for when a frame first nears the screen.
 *
 * `url` is the model's word, so it goes through the reply pictures' rule (`classifyImageSrc`, docs/design/a2ui.md §4):
 * a local path is read from the tab's computer, a remote address is never fetched (a request would tell the host the
 * model named who is looking) and stays one click away, and anything else is refused. Only a path with a model's
 * suffix (`model3dFormat`) is read at all.
 */

import { Box } from "lucide-react";
import { Suspense, useEffect, useRef, useState } from "react";
import {
	MODEL3D_HEIGHT,
	type Model3dFormat,
	model3dBackground,
	model3dFormat,
	model3dHeight,
	model3dRenderMode,
} from "../../../../../resources/gui-bridge/modes/a2ui-model3d-contracts";
import { Skeleton } from "../../../components/common";
import { useNearViewport } from "../../../hooks/use-near-viewport";
import { useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { lazyChunk } from "../../chunk-load";
import { basename } from "../../format";
import { useT } from "../../i18n";
import { classifyImageSrc } from "../../markdown";
import { isExternalWebUrl, openExternal } from "../../open-external";
import { Model3DFallback } from "../model3d/Model3DFallback";
import { readText, type ViewProps } from "./props";

const LazyViewer = lazyChunk(() => import("../model3d/Model3DViewer"));

/** How far from the screen a frame starts loading its viewer. */
const NEAR_SCREEN = "300px";

let webgl2 = false;

/**
 * Whether this page can make a WebGL 2 context (three.js draws on nothing less). The probe's own context is given
 * back at once: a browser keeps only so many. A yes is remembered; a no is asked again, since a context can be
 * refused for a moment.
 */
function hasWebgl2(): boolean {
	if (webgl2) return true;
	try {
		const context = document.createElement("canvas").getContext("webgl2");
		context?.getExtension("WEBGL_lose_context")?.loseContext();
		webgl2 = Boolean(context);
	} catch {
		webgl2 = false;
	}
	return webgl2;
}

const FRAME = "relative max-h-[70dvh] w-full overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line)";

function LocalModel({
	path,
	format,
	title,
	props,
}: {
	path: string;
	format: Model3dFormat;
	title: string;
	props: ViewProps["props"];
}) {
	const frame = useRef<HTMLDivElement>(null);
	const near = useNearViewport(frame, { continuous: true, margin: NEAR_SCREEN, settleMs: 100 });
	// Even the support check creates a context. Never run it for an unseen frame.
	const [supported, setSupported] = useState<boolean>();
	useEffect(() => {
		if (near && supported === undefined) setSupported(hasWebgl2());
	}, [near, supported]);
	const [failed, setFailed] = useState(false);
	const animation = props.animation;
	return (
		<div
			className={FRAME}
			data-a2ui-model3d-frame=""
			ref={frame}
			// A frame that shows only a reason is as short as a viewer may be.
			style={{ height: supported !== false && !failed ? model3dHeight(props.height) : MODEL3D_HEIGHT.min }}
		>
			{supported === false ? (
				<Model3DFallback reason="webgl" />
			) : supported ? (
				<Suspense fallback={<Skeleton className="absolute inset-0" />}>
					<LazyViewer
						near={near}
						animation={typeof animation === "string" || typeof animation === "boolean" ? animation : undefined}
						autoRotate={props.autoRotate === true}
						background={model3dBackground(props.background)}
						format={format}
						key={path}
						onFailure={setFailed}
						path={path}
						renderMode={model3dRenderMode(props.renderMode)}
						showAxes={props.showAxes === true}
						showBounds={props.showBounds === true}
						showGrid={props.showGrid === true}
						showSkeleton={props.showSkeleton === true}
						showStats={props.showStats === true}
						title={title}
						wireframe={props.wireframe === true}
					/>
				</Suspense>
			) : (
				<Skeleton className="absolute inset-0" />
			)}
		</div>
	);
}

export function Model3DView({ props }: ViewProps) {
	const t = useT();
	const workspace = useWorkspaceAccess();
	const description = readText(props.description);
	// A literal only: the validators refuse a bound `url`, and a value that is not text names no file.
	const source = classifyImageSrc(typeof props.url === "string" ? props.url : undefined);
	if (source.kind === "remote") {
		if (!workspace && !isExternalWebUrl(source.src)) return <span>{description || source.src}</span>;
		return (
			<span
				className="inline-flex max-w-full items-center gap-1.5 rounded-(--sc-radius-md) border border-(--sc-line) px-2 py-1 text-sc-md text-(--sc-text-subtle)"
				data-a2ui-model3d="remote"
				title={source.src}
			>
				<Box aria-hidden className="size-(--sc-icon-sm) shrink-0" />
				<span className="truncate">{description || t("a2ui.model3d.remote")}</span>
				<a
					className="shrink-0 text-(--sc-md-link) underline decoration-(--sc-md-link-url) hover:decoration-(--sc-md-link)"
					href={source.src}
					onClick={event => {
						event.preventDefault();
						openExternal(source.src);
					}}
				>
					{t("a2ui.open")}
				</a>
			</span>
		);
	}
	// Only a local path with a model's suffix is read; inline data and any other file are refused without a read.
	const path = source.kind === "local" ? source.path : undefined;
	if (!workspace && path) return <span className="font-mono">{path}</span>;
	const format = path === undefined ? undefined : model3dFormat(path);
	return (
		<figure
			aria-label={description ? undefined : t("a2ui.model3d.label")}
			className="m-0 min-w-0"
			data-a2ui-model3d={format ? "local" : "refused"}
		>
			{path !== undefined && format ? (
				<LocalModel format={format} path={path} props={props} title={description || basename(path)} />
			) : (
				<div className={FRAME} style={{ height: MODEL3D_HEIGHT.min }}>
					<Model3DFallback reason="unreadable" />
				</div>
			)}
			{description && (
				<figcaption className="mt-1 text-sc-xs wrap-anywhere text-(--sc-text-muted)">{description}</figcaption>
			)}
		</figure>
	);
}
