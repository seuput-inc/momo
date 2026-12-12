/**
 * Touch gestures of the picture viewer (`ZoomableImage`): two fingers zoom the picture, one finger moves a zoomed one,
 * a tap zooms in or back to the fit. A phone's page never zooms (`lib/no-page-zoom.ts`), so this is how a picture gets
 * bigger there. The viewport lightbox also accepts mouse drags and toolbar zoom.
 */
import { type PointerEvent, type RefObject, useLayoutEffect, useRef, useState } from "react";
import {
	type Box,
	clampView,
	FIT_VIEW,
	type PinchView,
	type Point,
	panView,
	pinchView,
	tapView,
	zoomView,
} from "../../lib/pinch-view";

/** A finger that travels this far is a gesture, and its lift is no tap. */
const TAP_SLOP_PX = 8;

interface Gesture {
	view: PinchView;
	points: Map<number, Point>;
}

function imageBox(element: HTMLElement): Box {
	const { width, height } = element.getBoundingClientRect();
	const image = element.querySelector("img");
	const aspect = image?.naturalWidth && image.naturalHeight ? image.naturalWidth / image.naturalHeight : undefined;
	return { width, height, aspect };
}

export function usePinchView(mouseGestures: boolean, target: RefObject<HTMLElement | null>) {
	const [view, setView] = useState<PinchView>(FIT_VIEW);
	const viewRef = useRef(view);
	viewRef.current = view;
	const points = useRef(new Map<number, Point>());
	const gesture = useRef<Gesture | null>(null);
	const moved = useRef(false);
	const lastPointer = useRef<Point | null>(null);

	const local = (event: PointerEvent<HTMLElement>): Point => {
		const rect = event.currentTarget.getBoundingClientRect();
		return { x: event.clientX - rect.left, y: event.clientY - rect.top };
	};
	// A rotation or a late image decode changes the fitted rectangle without a gesture.
	const zoomed = view.scale > 1;
	useLayoutEffect(() => {
		const element = target.current;
		if (!zoomed || !element) return;
		const fit = () => {
			const box = imageBox(element);
			setView(current => clampView(current, box));
		};
		const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(fit);
		observer?.observe(element);
		element.addEventListener("load", fit, true);
		return () => {
			observer?.disconnect();
			element.removeEventListener("load", fit, true);
		};
	}, [zoomed, target]);

	const restart = () => {
		gesture.current = points.current.size > 0 ? { view: viewRef.current, points: new Map(points.current) } : null;
	};

	const onPointerDown = (event: PointerEvent<HTMLElement>) => {
		if (event.pointerType !== "touch" && (!mouseGestures || event.button !== 0)) return;
		event.currentTarget.setPointerCapture?.(event.pointerId);
		if (points.current.size === 0) moved.current = false;
		points.current.set(event.pointerId, local(event));
		if (points.current.size > 1) moved.current = true;
		restart();
	};
	const onPointerMove = (event: PointerEvent<HTMLElement>) => {
		if (!points.current.has(event.pointerId) || !gesture.current) return;
		const at = local(event);
		points.current.set(event.pointerId, at);
		const start = gesture.current;
		const ids = [...points.current.keys()];
		if (ids.length >= 2) {
			const [a, b] = ids;
			const from = [start.points.get(a), start.points.get(b)];
			const to = [points.current.get(a), points.current.get(b)];
			if (from[0] && from[1] && to[0] && to[1])
				setView(pinchView(start.view, [from[0], from[1]], [to[0], to[1]], imageBox(event.currentTarget)));
			return;
		}
		const origin = start.points.get(event.pointerId);
		if (!origin) return;
		const delta = { x: at.x - origin.x, y: at.y - origin.y };
		if (Math.hypot(delta.x, delta.y) > TAP_SLOP_PX) moved.current = true;
		if (moved.current) setView(panView(start.view, delta, imageBox(event.currentTarget)));
	};
	const onPointerEnd = (event: PointerEvent<HTMLElement>) => {
		if (!points.current.delete(event.pointerId)) return;
		if (event.type === "pointercancel") moved.current = true;
		lastPointer.current = local(event);
		restart();
	};

	return {
		view,
		zoomed,
		handlers: {
			onPointerDown,
			onPointerMove,
			onPointerUp: onPointerEnd,
			onPointerCancel: onPointerEnd,
		},
		/**
		 * The viewer's click, when the last pointer was a finger: a gesture's lift does nothing, a tap zooms in around
		 * the finger or back to the fit. Other viewers keep their own mouse click for actual size.
		 */
		gestureClick(element: HTMLElement): boolean {
			const at = lastPointer.current;
			if (!at && !mouseGestures) return false;
			lastPointer.current = null;
			if (!moved.current) {
				const rect = imageBox(element);
				setView(tapView(viewRef.current, at ?? { x: rect.width / 2, y: rect.height / 2 }, rect));
			}
			moved.current = false;
			return true;
		},
		zoomBy(factor: number, element: HTMLElement) {
			const box = imageBox(element);
			setView(current => zoomView(current, factor, { x: box.width / 2, y: box.height / 2 }, box));
		},
		reset() {
			points.current.clear();
			gesture.current = null;
			moved.current = false;
			lastPointer.current = null;
			setView(FIT_VIEW);
		},
	};
}
