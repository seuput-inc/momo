/**
 * The viewer inside a `Model3D` frame (views/Model3D.tsx): the model's stage, and over it what looking an asset over
 * needs. This module and what it imports (scene.ts and formats.ts with three.js, load.ts, gltf-pack.ts) are one chunk,
 * loaded when a viewer first nears the screen, so a chat with no 3D model never pays for the engine.
 *
 * - One row of icons: a menu of views (front, back, left, right, top, three-quarter, reset), a menu of shadings, a
 *   menu of what is drawn over the model (grid, axes, bounding box, bones, measures), auto-rotate, the backdrop, a
 *   picture of the view, and the window-filling view. No words in the row: a name is a tooltip or a menu item.
 * - A model with animation clips gets a second row: play or pause, where the clip stands (drag to seek), its speed
 *   and, with more than one clip, which one.
 * - A choice follows its prop (`renderMode`, `showGrid`, `autoRotate`, `animation`, …) until the person sets it, and
 *   follows it again once the agent changes that prop.
 * - Nothing starts moving by itself under reduced motion or software compositing; the person can still start it.
 * - A model already drawn stays while its tab's link drops and comes back; one that failed to load is read again then.
 * - The window-filling view is a full `Sheet`. The stage's own element moves into it and back, so the model, its
 *   camera and its WebGL context stay as they are.
 */

import "./viewer.css";
import {
	Box,
	Camera,
	Contrast,
	Focus,
	Layers,
	Maximize,
	Minimize,
	Pause,
	Play,
	Rotate3d,
	Wallpaper,
} from "lucide-react";
import { type CSSProperties, useCallback, useEffect, useEffectEvent, useRef, useState } from "react";
import {
	MODEL3D_BACKGROUNDS,
	MODEL3D_RENDER_MODES,
	MODEL3D_SPEEDS,
	MODEL3D_VIEWS,
	type Model3dBackground,
	type Model3dFormat,
	type Model3dRenderMode,
	type Model3dView,
} from "../../../../../resources/gui-bridge/modes/a2ui-model3d-contracts";
import { type ContextMenuItem, IconButton, MenuButton, Select, Sheet, Skeleton } from "../../../components/common";
import { useRemoteStore } from "../../../stores/remote";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { toastError } from "../../../stores/toast";
import { bytesToBase64 } from "../../base64";
import { basename, uiLocale } from "../../format";
import { useT } from "../../i18n";
import { loadModel } from "./load";
import { Model3DFallback, type Model3dFailure } from "./Model3DFallback";
import { ModelError } from "./model-files";
import { type CameraPose, type ModelStats, openStage, type Stage } from "./scene";

/** How a viewer gets its model and its stage; a test passes its own. */
export interface Model3dEngine {
	load: typeof loadModel;
	open: typeof openStage;
}

const ENGINE: Model3dEngine = { load: loadModel, open: openStage };

export interface Model3DViewerProps {
	/** The model's path on the computer its tab runs on. */
	path: string;
	format: Model3dFormat;
	/** What the window-filling view is called: the model's caption, else its file name. */
	title: string;
	/** The shading to open in; without it, the wire mesh when `wireframe` is set, else the model's own materials. */
	renderMode: Model3dRenderMode | undefined;
	wireframe: boolean;
	showGrid: boolean;
	showAxes: boolean;
	showBounds: boolean;
	showSkeleton: boolean;
	showStats: boolean;
	/** The backdrop; without it, the surface the frame sits on. */
	background: Model3dBackground | undefined;
	autoRotate: boolean;
	/** The clip to play at once: its name, or true for the model's first one. */
	animation: string | boolean | undefined;
	/** Told whether the frame shows a reason instead of the model, so the frame can be as short as a reason needs. */
	onFailure?: (failed: boolean) => void;
	engine?: Model3dEngine;
	/** The inline frame is near the viewport. A full-window stage stays active independently. */
	near?: boolean;
}

type State = { status: "loading" } | { status: "ready"; stage: Stage } | { status: "failed"; reason: Model3dFailure };

/** Failures a second try can mend: a context the browser took back, a file that was not there yet. */
const RETRYABLE: ReadonlySet<Model3dFailure> = new Set(["lost", "unreadable"]);

const VIEW_LABELS: Record<Model3dView, string> = {
	front: "a2ui.model3d.view.front",
	back: "a2ui.model3d.view.back",
	left: "a2ui.model3d.view.left",
	right: "a2ui.model3d.view.right",
	top: "a2ui.model3d.view.top",
	iso: "a2ui.model3d.view.iso",
};

const MODE_LABELS: Record<Model3dRenderMode, string> = {
	pbr: "a2ui.model3d.mode.pbr",
	unlit: "a2ui.model3d.mode.unlit",
	wireframe: "a2ui.model3d.wireframe",
	normals: "a2ui.model3d.mode.normals",
};

const BACKGROUND_LABELS: Record<Model3dBackground, string> = {
	dark: "a2ui.model3d.background.dark",
	light: "a2ui.model3d.background.light",
	checker: "a2ui.model3d.background.checker",
};

/**
 * The backdrops as CSS behind the see-through canvas. They are the viewer's own, whatever the app's theme: an asset
 * is judged against a known dark, a known light, and a mid-grey checker that shows what is see-through.
 */
const BACKGROUND_STYLES: Record<Model3dBackground, CSSProperties> = {
	dark: { backgroundColor: "#16181c" },
	light: { backgroundColor: "#eef0f3" },
	checker: { background: "repeating-conic-gradient(#8a8e95 0% 25%, #7a7e85 0% 50%) 50% / 24px 24px" },
};

/** Reduced motion or software compositing: the model does not turn or play until the person asks. */
function prefersStill(): boolean {
	if (document.documentElement.dataset.gpu === "software") return true;
	return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

/** What the person chose for a value that otherwise follows `source`; forgotten once `source` changes. */
function useOwn<T>(source: unknown): [T | undefined, (value: T) => void] {
	const [own, setOwn] = useState<{ source: unknown; value: T | undefined }>({ source, value: undefined });
	// A changed prop drops the choice while rendering, so a prop that later returns to its old value is followed too.
	if (!Object.is(own.source, source)) setOwn({ source, value: undefined });
	return [Object.is(own.source, source) ? own.value : undefined, value => setOwn({ source, value })];
}

/**
 * The tab whose computer holds the file, and whether a read must wait for it: a page can draw before the tab is
 * attached on its computer or while the link to it is down (the reply pictures' rule, `useImageReads`).
 */
function useTabFiles(): { tabId: string | undefined; waiting: boolean } {
	const tabId = useRuntimeTabId();
	const device = useTabsStore(state => state.tabs.find(tab => tab.id === tabId)?.device);
	const attaching = useTabsStore(state => {
		const tab = state.tabs.find(entry => entry.id === tabId);
		return (
			tab?.ghost ||
			(!!tab?.device && (tab.status === "asleep" || tab.status === "starting" || tab.status === "restarting"))
		);
	});
	const link = useRemoteStore(state =>
		state.awaitingReconnectState
			? "connecting"
			: device && state.state?.hosts.find(entry => entry.deviceId === device)?.state,
	);
	return { tabId: tabId ?? undefined, waiting: Boolean(attaching || (link && link !== "online")) };
}

/** The colour behind an element: its own, else the nearest one an ancestor paints. */
function backdropColor(element: Element | null): string | undefined {
	for (let node = element; node; node = node.parentElement) {
		const color = getComputedStyle(node).backgroundColor;
		if (color && color !== "transparent" && !/,\s*0\)$/.test(color)) return color;
	}
	return undefined;
}

/** A clip's time as the timeline shows it: seconds to one decimal. */
const clock = (seconds: number) => seconds.toFixed(1);

/** A length to three figures, whole above a hundred. */
function length(value: number): string {
	return value.toLocaleString(
		uiLocale(),
		Math.abs(value) >= 100 ? { maximumFractionDigits: 0 } : { maximumSignificantDigits: 3 },
	);
}

/** The model's measures, over its top left corner. */
function Readout({ stats }: { stats: ModelStats }) {
	const t = useT();
	const count = (value: number) => value.toLocaleString(uiLocale());
	const scale = stats.metres ?? 1;
	const figures: Array<[label: string, value: string]> = [
		[t("a2ui.model3d.stats.triangles"), count(stats.triangles)],
		[t("a2ui.model3d.stats.vertices"), count(stats.vertices)],
		[t("a2ui.model3d.stats.meshes"), count(stats.meshes)],
		[t("a2ui.model3d.stats.materials"), count(stats.materials)],
		[t("a2ui.model3d.stats.bones"), count(stats.bones)],
	];
	// A length has a unit only when the model's format or the file fixes one.
	const size = `${stats.size.map(side => length(side * scale)).join(" × ")}${stats.metres === undefined ? "" : " m"}`;
	return (
		<dl
			aria-label={t("a2ui.model3d.stats")}
			className="pointer-events-none absolute top-1.5 left-1.5 m-0 flex max-w-[min(17rem,calc(100%-0.75rem))] flex-wrap gap-x-1.5 @min-[30rem]:max-w-[calc(100%-0.75rem)] rounded-(--sc-radius-md) border border-(--sc-line) omp-floating px-1.5 py-0.5 text-sc-xs tabular-nums shadow-none"
			data-a2ui-model3d-stats=""
		>
			{figures.map(([label, value]) => (
				<div className="flex gap-0.5" key={label}>
					<dt className="text-(--sc-text-muted)">{label}</dt>
					<dd className="m-0 text-(--sc-text)">{value}</dd>
				</div>
			))}
			<div className="flex gap-0.5">
				<dt className="text-(--sc-text-muted)">{t("a2ui.model3d.stats.size")}</dt>
				<dd className="m-0 text-(--sc-text)" data-a2ui-model3d-size="">
					{size}
				</dd>
			</div>
		</dl>
	);
}

const BAR =
	"pointer-events-auto flex min-w-0 max-w-full flex-wrap items-center rounded-(--sc-radius-md) border border-(--sc-line) omp-floating p-0.5 shadow-none";

function Viewer({
	path,
	format,
	title,
	renderMode,
	wireframe,
	showGrid,
	showAxes,
	showBounds,
	showSkeleton,
	showStats,
	background,
	autoRotate,
	animation,
	onFailure,
	near = true,
	engine = ENGINE,
	onRetry,
}: Model3DViewerProps & { onRetry: () => void }) {
	const t = useT();
	// The stage draws into an element of its own, which moves between the frame and the window-filling view.
	const [host] = useState(() => {
		const element = document.createElement("div");
		element.className = "absolute inset-0";
		element.dataset.a2uiModel3dStage = "";
		return element;
	});
	const slot = useCallback((node: HTMLDivElement | null) => node?.append(host), [host]);
	const view = useRef<HTMLDivElement>(null);
	const opened = useRef<Stage | undefined>(undefined);
	const { tabId, waiting } = useTabFiles();
	const [state, setState] = useState<State>({ status: "loading" });
	const [still] = useState(prefersStill);
	const [expanded, setExpanded] = useState(false);
	const [saving, setSaving] = useState(false);
	const [speed, setSpeed] = useState(1);
	const [time, setTime] = useState(0);
	const [ownMode, setMode] = useOwn<Model3dRenderMode>(`${renderMode ?? ""}/${wireframe}`);
	const [ownGrid, setGrid] = useOwn<boolean>(showGrid);
	const [ownAxes, setAxes] = useOwn<boolean>(showAxes);
	const [ownBounds, setBounds] = useOwn<boolean>(showBounds);
	const [ownSkeleton, setSkeleton] = useOwn<boolean>(showSkeleton);
	const [ownStats, setStats] = useOwn<boolean>(showStats);
	const [ownBackground, setBackground] = useOwn<Model3dBackground | "surface">(background);
	const [ownRotating, setRotating] = useOwn<boolean>(autoRotate);
	const [ownClip, setClip] = useOwn<{ index: number; playing: boolean }>(animation);

	const stage = state.status === "ready" ? state.stage : undefined;
	const clips = stage?.clips ?? [];
	const mode = ownMode ?? renderMode ?? (wireframe ? "wireframe" : "pbr");
	const grid = ownGrid ?? showGrid;
	const axes = ownAxes ?? showAxes;
	const bounds = ownBounds ?? showBounds;
	const skeleton = ownSkeleton ?? showSkeleton;
	const stats = ownStats ?? showStats;
	const backdrop =
		state.status === "failed" || ownBackground === "surface" ? undefined : (ownBackground ?? background);
	const rotating = ownRotating ?? (autoRotate && !still);
	// The clip the agent asked for: by name, or the first one; none when the model has no such clip.
	const asked =
		typeof animation === "string" ? clips.findIndex(clip => clip.name === animation) : animation === true ? 0 : -1;
	const clip = ownClip?.index ?? Math.max(asked, 0);
	const playing = ownClip?.playing ?? (asked >= 0 && !still);
	const duration = clips[clip]?.duration ?? 0;

	const takeOver = useEffectEvent(() => setRotating(false));
	const lose = useEffectEvent(() => {
		opened.current?.dispose();
		opened.current = undefined;
		setExpanded(false);
		setState({ status: "failed", reason: "lost" });
	});
	const tick = useEffectEvent((seconds: number) => setTime(seconds));
	const active = near || expanded;
	const failed = state.status === "failed";
	// Scrolling can resume a released stage, but a failed file stays at its fallback height.
	// Only a new connection or the Retry button (which remounts Viewer) starts another attempt.
	useEffect(() => {
		if (!waiting) setState(current => (current.status === "failed" ? { status: "loading" } : current));
	}, [waiting]);
	const pose = useRef<CameraPose | undefined>(undefined);
	const resume = useEffectEvent((next: Stage) => {
		if (!pose.current) return;
		pose.current = undefined;
		if (time && next.clips[clip]) next.seek(clip, time);
	});
	useEffect(() => {
		if (!active) {
			if (opened.current) {
				pose.current = opened.current.cameraPose();
				opened.current.dispose();
				opened.current = undefined;
				setState({ status: "loading" });
			}
			return;
		}
		if (waiting || failed || opened.current) return;
		const controller = new AbortController();
		engine
			.load(path, format, tabId, controller.signal)
			.then(source =>
				controller.signal.aborted
					? undefined
					: engine.open(
							host,
							source,
							{ onTakeOver: takeOver, onLost: lose, onTime: tick },
							controller.signal,
							pose.current,
						),
			)
			.then(next => {
				if (controller.signal.aborted) return next?.dispose();
				if (!next) return;
				resume(next);
				opened.current = next;
				setState({ status: "ready", stage: next });
			})
			.catch((error: unknown) => {
				if (controller.signal.aborted) return;
				setState({ status: "failed", reason: error instanceof ModelError ? error.reason : "invalid" });
			});
		return () => {
			controller.abort();
		};
	}, [active, engine, failed, host, path, format, tabId, waiting]);
	// Also release the stage when virtualization removes the row before an observer notification.
	useEffect(() => () => opened.current?.dispose(), []);
	useEffect(() => {
		onFailure?.(failed);
	}, [onFailure, failed]);

	useEffect(() => stage?.setRenderMode(mode), [stage, mode]);
	useEffect(() => stage?.setGrid(grid), [stage, grid]);
	useEffect(() => stage?.setAxes(axes), [stage, axes]);
	useEffect(() => stage?.setBounds(bounds), [stage, bounds]);
	useEffect(() => stage?.setSkeleton(skeleton), [stage, skeleton]);
	useEffect(() => stage?.setAutoRotate(rotating), [stage, rotating]);
	useEffect(() => stage?.setSpeed(speed), [stage, speed]);
	useEffect(() => stage?.setImmersive(expanded), [stage, expanded]);
	useEffect(() => {
		if (!stage || stage.clips.length === 0) return;
		if (playing) stage.play(clip);
		else stage.pause();
	}, [stage, clip, playing]);

	const look = (to: Model3dView | "reset") => {
		// A chosen side stays: a model that turned by itself stops.
		if (rotating) setRotating(false);
		if (to === "reset") stage?.resetCamera();
		else stage?.setView(to);
	};
	const pick = (index: number) => {
		setTime(0);
		stage?.seek(index, 0);
		setClip({ index, playing: true });
	};
	const seek = (seconds: number) => {
		setTime(seconds);
		stage?.seek(clip, seconds);
	};
	const shoot = async () => {
		if (!stage) return;
		setSaving(true);
		try {
			// A checker stands for nothing behind the model: the picture keeps it see-through.
			const picture = await stage.capture(backdrop === "checker" ? undefined : backdropColor(view.current));
			if (!picture) throw new Error("The view could not be read.");
			const name = `${basename(path).replace(/\.[^.]*$/, "") || "model"}.png`;
			const result = await window.omp.system.saveImage(
				name,
				"image/png",
				bytesToBase64(new Uint8Array(await picture.arrayBuffer())),
			);
			if (result.error) toastError({ title: t("image.saveFailed"), error: result.error });
		} catch (cause) {
			toastError({ title: t("image.saveFailed"), error: cause });
		} finally {
			setSaving(false);
		}
	};

	const viewItems: ContextMenuItem[] = [
		...MODEL3D_VIEWS.map(to => ({ id: to, label: t(VIEW_LABELS[to]), onSelect: () => look(to) })),
		{
			id: "reset",
			label: t("a2ui.model3d.resetCamera"),
			icon: Focus,
			separatorBefore: true,
			onSelect: () => look("reset"),
		},
	];
	const modeItems: ContextMenuItem[] = MODEL3D_RENDER_MODES.map(value => ({
		id: value,
		label: t(MODE_LABELS[value]),
		checked: mode === value,
		onSelect: () => setMode(value),
	}));
	const overlayItems: ContextMenuItem[] = [
		{ id: "grid", label: t("a2ui.model3d.grid"), checked: grid, onSelect: () => setGrid(!grid) },
		{ id: "axes", label: t("a2ui.model3d.axes"), checked: axes, onSelect: () => setAxes(!axes) },
		{ id: "bounds", label: t("a2ui.model3d.bounds"), checked: bounds, onSelect: () => setBounds(!bounds) },
		// Bones are offered for a model that has some.
		...(stage?.rigged
			? [
					{
						id: "skeleton",
						label: t("a2ui.model3d.skeleton"),
						checked: skeleton,
						onSelect: () => setSkeleton(!skeleton),
					},
				]
			: []),
		{
			id: "stats",
			label: t("a2ui.model3d.stats"),
			checked: stats,
			separatorBefore: true,
			onSelect: () => setStats(!stats),
		},
	];
	// Choosing the backdrop that is on takes it off again: back to the surface the frame sits on.
	const backgroundItems: ContextMenuItem[] = MODEL3D_BACKGROUNDS.map(value => ({
		id: value,
		label: t(BACKGROUND_LABELS[value]),
		checked: backdrop === value,
		onSelect: () => setBackground(backdrop === value ? "surface" : value),
	}));

	const chrome = (
		<div
			className="@container absolute inset-0"
			data-a2ui-model3d-background={backdrop ?? "surface"}
			data-a2ui-model3d-view=""
			ref={view}
			style={backdrop ? BACKGROUND_STYLES[backdrop] : undefined}
		>
			<div className="absolute inset-0" ref={slot} />
			{state.status === "loading" && <Skeleton className="absolute inset-0" />}
			{state.status === "failed" && (
				<Model3DFallback onRetry={RETRYABLE.has(state.reason) ? onRetry : undefined} reason={state.reason} />
			)}
			{stage && stats && <Readout stats={stage.stats} />}
			{stage && (
				// The rows span the frame so they may use its whole width on a phone; only the rows take the pointer.
				<div
					className="pointer-events-none absolute inset-x-1.5 bottom-1.5 flex flex-col items-center gap-1"
					data-a2ui-model3d-bars=""
				>
					{clips.length > 0 && (
						<div
							aria-label={t("a2ui.model3d.animation")}
							className={`${BAR} w-full max-w-md gap-1`}
							data-a2ui-model3d-timeline=""
							role="group"
						>
							<IconButton
								icon={playing ? <Pause /> : <Play />}
								label={t(playing ? "a2ui.model3d.pause" : "a2ui.model3d.play")}
								onClick={() => setClip({ index: clip, playing: !playing })}
								tooltipSide="top"
							/>
							{/* A bare range: the kit's Slider draws its name and value above it, a row this bar has no room for. */}
							<input
								aria-label={t("a2ui.model3d.timeline")}
								aria-valuetext={`${clock(Math.min(time, duration))} / ${clock(duration)}`}
								className="min-w-[min(6rem,100%)] flex-1 cursor-pointer accent-(--sc-accent)"
								max={duration}
								min={0}
								onChange={event => seek(Number(event.target.value))}
								step={0.01}
								type="range"
								value={Math.min(time, duration)}
							/>
							<span aria-hidden className="shrink-0 px-0.5 text-sc-xs text-(--sc-text-muted) tabular-nums">
								{clock(Math.min(time, duration))} / {clock(duration)}
							</span>
							{/* On a narrow frame these wrap to a line of their own, so the timeline keeps room to drag. */}
							<div className="ms-auto flex max-w-full items-center gap-1">
								<Select
									aria-label={t("a2ui.model3d.speed")}
									className="w-[4.75rem]"
									controlSize="sm"
									onChange={event => setSpeed(Number(event.target.value))}
									options={MODEL3D_SPEEDS.map(rate => ({ value: String(rate), label: `${rate}x` }))}
									value={String(speed)}
								/>
								{clips.length > 1 && (
									<Select
										aria-label={t("a2ui.model3d.clip")}
										className="max-w-32"
										controlSize="sm"
										onChange={event => pick(Number(event.target.value))}
										options={clips.map((entry, index) => ({
											value: String(index),
											label: entry.name || t("a2ui.model3d.clipUnnamed", { n: index + 1 }),
										}))}
										value={String(clip)}
									/>
								)}
							</div>
						</div>
					)}
					<div
						aria-label={t("a2ui.model3d.controls")}
						className={`${BAR} justify-center gap-0.5`}
						data-a2ui-model3d-controls=""
						role="group"
					>
						<MenuButton
							icon={<Box />}
							items={viewItems}
							label={t("a2ui.model3d.view")}
							side="above"
							tooltipSide="top"
						/>
						<MenuButton
							icon={<Contrast />}
							items={modeItems}
							label={t("a2ui.model3d.mode")}
							side="above"
							tooltipSide="top"
						/>
						<MenuButton
							icon={<Layers />}
							items={overlayItems}
							label={t("a2ui.model3d.overlays")}
							side="above"
							tooltipSide="top"
						/>
						<IconButton
							icon={<Rotate3d />}
							label={t("a2ui.model3d.autoRotate")}
							onClick={() => setRotating(!rotating)}
							pressed={rotating}
							tooltipSide="top"
						/>
						<span aria-hidden className="mx-0.5 h-4 w-px shrink-0 bg-(--sc-line)" />
						<MenuButton
							icon={<Wallpaper />}
							items={backgroundItems}
							label={t("a2ui.model3d.background")}
							side="above"
							tooltipSide="top"
						/>
						<IconButton
							icon={<Camera />}
							label={t("a2ui.model3d.screenshot")}
							loading={saving}
							onClick={() => void shoot()}
							tooltipSide="top"
						/>
						<IconButton
							icon={expanded ? <Minimize /> : <Maximize />}
							label={t(expanded ? "a2ui.model3d.exitFullscreen" : "a2ui.model3d.fullscreen")}
							onClick={() => setExpanded(!expanded)}
							pressed={expanded}
							tooltipSide="top"
						/>
					</div>
				</div>
			)}
		</div>
	);

	return (
		<>
			{!expanded && chrome}
			<Sheet
				bodyClassName="relative p-0"
				onClose={() => setExpanded(false)}
				open={expanded}
				placement="full"
				title={title}
			>
				{expanded && chrome}
			</Sheet>
		</>
	);
}

/** A retry mounts the viewer again: a lost context cannot draw, so the next stage makes its own canvas. */
export default function Model3DViewer(props: Model3DViewerProps) {
	const [attempt, setAttempt] = useState(0);
	return <Viewer key={attempt} {...props} onRetry={() => setAttempt(count => count + 1)} />;
}
