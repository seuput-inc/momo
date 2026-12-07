import { type RefObject, useEffect } from "react";
import type { PreviewRequest } from "../../../shared/preview";

const OVERLAYS =
	'.omp-dialog-overlay, [role="dialog"], [role="alertdialog"], [role="menu"], [data-state="open"][data-popover]';

/** Tells the host where the preview surface is, so it can position the native view or size the streamed page. */
export function usePreviewLayout(
	surface: RefObject<HTMLElement | null>,
	web: boolean,
	shown: boolean,
	command: (request: PreviewRequest) => void,
) {
	useEffect(() => {
		const element = surface.current;
		if (!element) return;
		let frame = 0;
		let lastLayout = "";
		const update = () => {
			cancelAnimationFrame(frame);
			frame = requestAnimationFrame(() => {
				const b = element.getBoundingClientRect();
				const covered =
					!web && [...document.querySelectorAll(OVERLAYS)].some(node => node.getClientRects().length > 0);
				const request: PreviewRequest = {
					action: "layout",
					bounds: web
						? { x: 0, y: 0, width: Math.round(b.width), height: Math.round(b.height) }
						: { x: b.x, y: b.y, width: b.width, height: b.height },
					visible: shown && !covered,
					...(web ? { dpr: window.devicePixelRatio } : {}),
				};
				const key = web
					? JSON.stringify(request)
					: `${JSON.stringify(request)}@${window.innerWidth}x${window.innerHeight}`;
				if (key === lastLayout) return;
				lastLayout = key;
				command(request);
			});
		};
		const onScroll = ({ target }: Event) => {
			if (
				target instanceof Node &&
				target !== document &&
				target !== document.documentElement &&
				!target.contains(element)
			)
				return;
			update();
		};
		const resize = new ResizeObserver(update);
		resize.observe(element);
		const mutations = new MutationObserver(update);
		if (!web) {
			mutations.observe(document.body, {
				childList: true,
				subtree: true,
				attributes: true,
				attributeFilter: ["aria-hidden", "data-state", "style"],
			});
		}
		window.addEventListener("resize", update);
		window.addEventListener("scroll", onScroll, true);
		update();
		return () => {
			cancelAnimationFrame(frame);
			resize.disconnect();
			mutations.disconnect();
			window.removeEventListener("resize", update);
			window.removeEventListener("scroll", onScroll, true);
		};
	}, [surface, web, shown, command]);
	useEffect(
		() => () => command({ action: "layout", bounds: { x: 0, y: 0, width: 0, height: 0 }, visible: false }),
		[command],
	);
}
