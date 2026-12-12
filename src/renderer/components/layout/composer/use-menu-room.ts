import { type RefObject, useLayoutEffect } from "react";

/** Prefer the space above the box, leaving 16 px for the gap and edge. When even a search
 * header and a couple of rows won't fit, open inside, just above the toolbar. */
export function menuPlacement(top: number, bottom: number, toolbar: number, expanded: boolean) {
	const inside = expanded || top < 176;
	const inset = inside ? Math.max(0, bottom - toolbar) + 4 : 0;
	return { inside, inset, room: Math.max(0, Math.floor(inside ? bottom - inset - 8 : top - 16)) };
}

export function useMenuRoom(ref: RefObject<HTMLElement | null>, present = true) {
	useLayoutEffect(() => {
		const menu = ref.current;
		const anchor = menu?.closest<HTMLElement>(".omp-composer-anchor");
		const pane = anchor?.closest<HTMLElement>(".omp-session-pane");
		if (!present || !menu || !anchor || !pane) return;
		const toolbar = anchor.querySelector(".omp-composer-toolbar");
		const measure = () => {
			const bounds = pane.getBoundingClientRect();
			const box = anchor.getBoundingClientRect();
			const top = Math.max(bounds.top, window.visualViewport?.offsetTop ?? 0);
			const end = Math.min(
				bounds.bottom,
				toolbar?.getBoundingClientRect().top ?? box.bottom,
				window.visualViewport ? window.visualViewport.offsetTop + window.visualViewport.height : window.innerHeight,
			);
			const { inside, inset, room } = menuPlacement(
				box.top - top,
				box.bottom - top,
				end - top,
				!!anchor.closest(".omp-composer-region--expanded"),
			);
			menu.toggleAttribute("data-inside", inside);
			menu.style.setProperty("--menu-inset", `${inset}px`);
			menu.style.setProperty("--menu-room", `${room}px`);
		};
		measure();
		const observer = typeof ResizeObserver === "function" ? new ResizeObserver(measure) : null;
		observer?.observe(pane);
		observer?.observe(anchor);
		if (toolbar) observer?.observe(toolbar);
		window.addEventListener("resize", measure);
		window.visualViewport?.addEventListener("resize", measure);
		return () => {
			window.removeEventListener("resize", measure);
			window.visualViewport?.removeEventListener("resize", measure);
			observer?.disconnect();
		};
	}, [ref, present]);
}
