import { type RefObject, useEffect, useState } from "react";

/**
 * File previews stay loaded once seen. GPU stages instead follow the frame both ways.
 * Delay expensive reads through the first measurements of a virtual row: a card that
 * flashes through the viewport while the transcript pins its tail may be many screens away.
 */
export function useNearViewport(
	ref: RefObject<HTMLElement | null>,
	{ margin = "600px 0px", continuous = false, settleMs = 0 } = {},
): boolean {
	const [near, setNear] = useState(() => typeof IntersectionObserver !== "function");
	const done = near && !continuous;
	useEffect(() => {
		const element = ref.current;
		if (done || !element || typeof IntersectionObserver !== "function") return;
		let timer: ReturnType<typeof setTimeout> | undefined;
		const observer = new IntersectionObserver(
			entries => {
				clearTimeout(timer);
				const inside = entries.at(-1)?.isIntersecting === true;
				if (!inside) {
					if (continuous) setNear(false);
				} else if (settleMs) timer = setTimeout(() => setNear(true), settleMs);
				else setNear(true);
			},
			{ rootMargin: margin },
		);
		observer.observe(element);
		return () => {
			clearTimeout(timer);
			observer.disconnect();
		};
	}, [done, ref, margin, continuous, settleMs]);
	return near;
}
