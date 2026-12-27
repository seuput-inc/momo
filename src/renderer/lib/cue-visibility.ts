interface Cue {
	node: HTMLSpanElement;
	delay: string;
	period: number;
	intersecting: boolean;
	visible?: boolean;
	start?: number;
}

const cues = new Map<Element, Cue>();
let observer: IntersectionObserver | undefined;

function intersections(entries: IntersectionObserverEntry[]) {
	const changed: Cue[] = [];
	for (const { target, isIntersecting } of entries) {
		const cue = cues.get(target);
		if (!cue) continue;
		cue.intersecting = isIntersecting;
		changed.push(cue);
	}
	refresh(changed);
}

function visibilityChanged() {
	refresh(cues.values());
}

function refresh(changed: Iterable<Cue>) {
	const now = Number(document.timeline?.currentTime ?? performance.now());
	const showing = document.visibilityState !== "hidden";
	const updates = [];
	// Only a returning cue needs to find its old animations. Finish every lookup before changing any style.
	for (const cue of changed) {
		const visible = showing && cue.intersecting;
		if (visible === cue.visible) continue;
		cue.visible = visible;
		const loops =
			visible && cue.start !== undefined
				? cue.node
						.getAnimations?.({ subtree: true })
						.filter(a => /^omp-(live-shine|working-arc)-/.test((a as CSSAnimation).animationName))
				: undefined;
		updates.push({ cue, loops });
	}
	for (const { cue, loops } of updates) {
		const { node, delay, period } = cue;
		if (cue.visible) {
			// The ten-fps clock can be up to a step behind when CSS pauses. Resume from the original
			// epoch instead of accumulating that error on every trip across the viewport edge.
			if (loops?.length && cue.start !== undefined) {
				for (const loop of loops) loop.currentTime = now - cue.start;
			} else {
				cue.start = now;
				node.style.setProperty(delay, `${-Math.round(now % period)}ms`);
			}
		}
		node.toggleAttribute("data-paused", !cue.visible);
	}
}

/** A stable React ref. Scrolling changes only the cue's CSS, without rendering its row or subscribing idle titles. */
export function cueRef(delay: string, period: number) {
	return (node: HTMLSpanElement | null) => {
		if (!node) return;
		if (typeof IntersectionObserver === "function") observer ??= new IntersectionObserver(intersections);
		const cue = { node, delay, period, intersecting: !observer };
		if (!cues.size) document.addEventListener("visibilitychange", visibilityChanged);
		cues.set(node, cue);
		refresh([cue]);
		observer?.observe(node);
		return () => {
			observer?.unobserve(node);
			cues.delete(node);
			node.removeAttribute("data-paused");
			node.style.removeProperty(delay);
			if (cues.size) return;
			observer?.disconnect();
			observer = undefined;
			document.removeEventListener("visibilitychange", visibilityChanged);
		};
	};
}
