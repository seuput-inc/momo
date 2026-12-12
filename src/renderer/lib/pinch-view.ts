/**
 * The picture viewer's own zoom on a touch screen: a phone's page never zooms (`no-page-zoom.ts`), so the viewer
 * scales its picture itself. A view is `translate(x, y) scale(scale)` with the transform origin at the box's top left;
 * a contained picture is centered inside the box at scale 1. Pure, so the gesture's math is tested without a browser.
 */

export interface PinchView {
	scale: number;
	x: number;
	y: number;
}

export interface Point {
	x: number;
	y: number;
}

export interface Box {
	width: number;
	height: number;
	/** Natural width / height for an object-contain picture. Other content fills the box. */
	aspect?: number;
}

export const FIT_VIEW: PinchView = { scale: 1, x: 0, y: 0 };
export const MAX_PINCH_SCALE = 8;
/** How far a tap zooms in when the picture fits. */
export const TAP_ZOOM_SCALE = 2.5;

/** Translation is relative to the top-left of the element, including its scaled letterbox margins. */
function clampAxis(offset: number, size: number, picture: number, scale: number): number {
	const center = ((1 - scale) * size) / 2;
	const travel = Math.max(0, picture * scale - size) / 2;
	return Math.min(center + travel, Math.max(center - travel, offset));
}

export function clampView(view: PinchView, box: Box): PinchView {
	const scale = Math.min(MAX_PINCH_SCALE, Math.max(1, view.scale));
	const { width, height, aspect } = box;
	const x = clampAxis(view.x, width, aspect ? Math.min(width, height * aspect) : width, scale);
	const y = clampAxis(view.y, height, aspect ? Math.min(height, width / aspect) : height, scale);
	return { scale, x, y };
}

function midpoint(a: Point, b: Point): Point {
	return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
}

function distance(a: Point, b: Point): number {
	return Math.hypot(a.x - b.x, a.y - b.y);
}

/**
 * Two fingers from (a0, b0) to (a1, b1): the scale follows their distance, and the picture point that sat under
 * their midpoint stays under it (so the picture moves with the fingers too).
 */
export function pinchView(start: PinchView, from: [Point, Point], to: [Point, Point], box: Box): PinchView {
	const before = distance(from[0], from[1]);
	if (before < 1) return start;
	const m0 = midpoint(from[0], from[1]);
	const m1 = midpoint(to[0], to[1]);
	const scale = Math.min(MAX_PINCH_SCALE, Math.max(1, start.scale * (distance(to[0], to[1]) / before)));
	const px = (m0.x - start.x) / start.scale;
	const py = (m0.y - start.y) / start.scale;
	return clampView({ scale, x: m1.x - px * scale, y: m1.y - py * scale }, box);
}

/** One finger moves a zoomed picture; a fitted one stays put. */
export function panView(start: PinchView, delta: Point, box: Box): PinchView {
	if (start.scale <= 1) return start;
	return clampView({ ...start, x: start.x + delta.x, y: start.y + delta.y }, box);
}

/** Zoom around a fixed point, keeping the detail under it stationary. */
export function zoomView(view: PinchView, factor: number, at: Point, box: Box): PinchView {
	const scale = Math.min(MAX_PINCH_SCALE, Math.max(1, view.scale * factor));
	const ratio = scale / view.scale;
	return clampView({ scale, x: at.x - (at.x - view.x) * ratio, y: at.y - (at.y - view.y) * ratio }, box);
}

/** A tap: back to the fit when zoomed, else in to {@link TAP_ZOOM_SCALE} around the tapped point. */
export function tapView(view: PinchView, at: Point, box: Box): PinchView {
	if (view.scale > 1) return FIT_VIEW;
	return zoomView(view, TAP_ZOOM_SCALE, at, box);
}

/**
 * One finger moves a zoomed view as far as its edges allow and hands back what is left (`leftover`, in screen
 * pixels), so the caller can scroll what is under the finger by it: a zoomed file still scrolls on past the edge.
 */
export function panWithin(view: PinchView, delta: Point, box: Box): { view: PinchView; leftover: Point } {
	const next = view.scale <= 1 ? view : clampView({ ...view, x: view.x + delta.x, y: view.y + delta.y }, box);
	return { view: next, leftover: { x: delta.x - (next.x - view.x), y: delta.y - (next.y - view.y) } };
}
