/**
 * What brings a bot's face to life, loaded on demand by `BotFace` (adapted from momobot's
 * `app/src/lib/agents/avatar-motion.ts`, `useAvatarPresence` and its shared pointer and visibility watchers, MIT;
 * LICENSES/MIT-momobot.txt). It joins the face's own life (`bot-face-life.ts`: where it looks, when it blinks, how it
 * breathes) to the rig that moves it (`bot-face-rig.ts`), and tells both what happens around the face: its bot's
 * state, a pointer passing close (followed with the eyes, only while it is free or waiting on the person; a pause
 * there turns the head, and it finds its own way back afterwards), a press (a small squash). A run that ends well
 * gets a short smile of the eyes.
 *
 * Every awake face steps in the rig's one shared frame loop. A face off screen, in a hidden window or under reduced
 * motion leaves it, lets go of its timers and its pointer watch, and shows its state's eyes in one cut.
 */
import { type FacePresence, type FaceTraits, faceTraits } from "./bot-face";
import { type FaceCharacter, FaceLife, type FaceMood, faceCharacter } from "./bot-face-life";
import { type AvatarLook, createAvatarRig } from "./bot-face-rig";

/** Faces attached since the page loaded, and when it did: no two instances share a stream of decisions. */
let instances = 0;
const SESSION = Date.now();

/** How close the cursor gets before a face notices it, in CSS pixels from its centre. */
const POINTER_REACH = 150;
/** The most a followed pointer moves the eyes: noticing, not staring. */
const POINTER_PULL = 1.1;
/** A cached rect this old is measured again. */
const RECT_STALE_MS = 400;
/** How long the cheer after a run lasts. */
export const CHEER_MS = 2600;
/** A face just off the edge is already awake, so scrolling one into view never catches it still. */
const VISIBLE_MARGIN = "128px";

/** One pointer listener for every face, handed out once per animation frame. */
type PointerWatcher = (x: number, y: number, now: number) => void;
const pointerWatchers = new Set<PointerWatcher>();
let pointerX = 0;
let pointerY = 0;
let pointerFrame = 0;

function onPointerMove(event: PointerEvent): void {
	pointerX = event.clientX;
	pointerY = event.clientY;
	if (pointerFrame) return;
	pointerFrame = requestAnimationFrame(now => {
		pointerFrame = 0;
		for (const watcher of [...pointerWatchers]) watcher(pointerX, pointerY, now);
	});
}

function onPointerLeave(): void {
	if (pointerFrame) cancelAnimationFrame(pointerFrame);
	pointerFrame = 0;
	for (const watcher of [...pointerWatchers])
		watcher(Number.POSITIVE_INFINITY, Number.POSITIVE_INFINITY, performance.now());
}

function watchPointer(watcher: PointerWatcher): () => void {
	pointerWatchers.add(watcher);
	if (pointerWatchers.size === 1) {
		window.addEventListener("pointermove", onPointerMove, { passive: true });
		document.addEventListener("pointerleave", onPointerLeave);
		window.addEventListener("blur", onPointerLeave);
	}
	return () => {
		pointerWatchers.delete(watcher);
		if (pointerWatchers.size > 0) return;
		window.removeEventListener("pointermove", onPointerMove);
		document.removeEventListener("pointerleave", onPointerLeave);
		window.removeEventListener("blur", onPointerLeave);
		if (pointerFrame) cancelAnimationFrame(pointerFrame);
		pointerFrame = 0;
	};
}

/** One intersection observer for every face. */
const visibilityListeners = new Map<Element, (visible: boolean) => void>();
let visibilityObserver: IntersectionObserver | null = null;

function watchVisibility(node: Element, onChange: (visible: boolean) => void): () => void {
	if (typeof IntersectionObserver === "undefined") return () => {};
	visibilityObserver ??= new IntersectionObserver(
		entries => {
			for (const entry of entries) visibilityListeners.get(entry.target)?.(entry.isIntersecting);
		},
		{ rootMargin: VISIBLE_MARGIN },
	);
	visibilityListeners.set(node, onChange);
	visibilityObserver.observe(node);
	return () => {
		visibilityListeners.delete(node);
		visibilityObserver?.unobserve(node);
		if (visibilityListeners.size > 0) return;
		visibilityObserver?.disconnect();
		visibilityObserver = null;
	};
}

/** States where a nearby pointer is worth a look: the bot is free, or attending to the person. */
const FOLLOWS_POINTER: Record<FacePresence, boolean> = {
	idle: true,
	waiting: true,
	happy: true,
	thinking: false,
	troubled: false,
};

export interface BotFaceMotion {
	/** Its bot's state changed. */
	update(presence: FacePresence, asleep?: boolean): void;
	dispose(): void;
}

export interface BotFaceOptions {
	traits?: FaceTraits;
	/** Its bot is paused. */
	asleep?: boolean;
	/** This instance's own stream of decisions (a test's fixed one); every attached face gets its own otherwise. */
	stream?: string;
	character?: FaceCharacter;
}

/** Brings the face `BotFace` drew in `node` to life for `seed`, starting in `presence`. */
export function attachBotFace(
	node: HTMLElement,
	seed: string,
	presence: FacePresence,
	options: BotFaceOptions = {},
): BotFaceMotion {
	const reduced = window.matchMedia?.("(prefers-reduced-motion: reduce)");
	const character = options.character ?? faceCharacter(seed);
	let asleep = options.asleep ?? false;
	let wanted = presence;
	let shown = presence;
	const mood = (): FaceMood => (asleep ? "asleep" : shown);
	const life = new FaceLife(character, options.stream ?? `${seed}:${++instances}:${SESSION}`, mood());
	const rig = createAvatarRig(node, options.traits ?? faceTraits(seed), character, life);
	let visible = true;
	let pointer: AvatarLook | null = null;
	let pointerAnchor: AvatarLook | null = null;
	let pointerTimer: ReturnType<typeof setTimeout> | undefined;
	let cheerTimer: ReturnType<typeof setTimeout> | undefined;
	const awake = () => visible && !document.hidden && !reduced?.matches;
	const stopTimers = () => {
		clearTimeout(pointerTimer);
		clearTimeout(cheerTimer);
		pointerTimer = cheerTimer = undefined;
	};

	const apply = () => {
		// CSS shares the visibility gate and the transient cheer with the rig.
		if (!awake()) delete node.dataset.faceLive;
		else if (node.dataset.faceLive !== shown) node.dataset.faceLive = shown;
		life.setMood(mood());
		life.attend(!asleep && FOLLOWS_POINTER[shown] ? pointer : null);
		// Asleep, hidden or reduced, the state still reads: the rig lands its eyes in one cut.
		rig.update(shown);
	};

	let rect: DOMRect | null = null;
	let measuredAt = Number.NEGATIVE_INFINITY;
	const dropPointer = () => {
		clearTimeout(pointerTimer);
		pointerTimer = undefined;
		pointerAnchor = null;
		pointer = null;
	};
	const followPointer = (x: number, y: number, now: number) => {
		if (now - measuredAt > RECT_STALE_MS) {
			rect = node.getBoundingClientRect();
			measuredAt = now;
		}
		if (!rect || rect.width === 0) return;
		const dx = x - (rect.left + rect.width / 2);
		const dy = y - (rect.top + rect.height / 2);
		const distance = Math.hypot(dx, dy);
		const reach = Math.max(POINTER_REACH * character.curiosity, rect.width * 1.8);
		if (distance > reach) {
			if (!pointer) return;
			dropPointer();
			apply();
			return;
		}
		const eager = shown === "waiting" ? 1.25 : 1;
		const edge = Math.min(1, (reach - distance) / (reach * 0.25));
		const pull =
			POINTER_PULL * character.curiosity * eager * Math.min(1, distance / Math.max(32, rect.width * 0.8)) * edge;
		pointer = distance < 1 ? { x: 0, y: 0 } : { x: (dx / distance) * pull, y: (dy / distance) * pull };
		apply();
		if (asleep || !FOLLOWS_POINTER[shown]) return;
		// A passing cursor gets a glance; a deliberate pause there gets a small perk, once.
		if (!pointerAnchor || Math.hypot(x - pointerAnchor.x, y - pointerAnchor.y) > Math.max(10, rect.width * 0.1)) {
			clearTimeout(pointerTimer);
			pointerAnchor = { x, y };
			pointerTimer = setTimeout(
				() => {
					pointerTimer = undefined;
					if (awake() && pointer && !asleep && FOLLOWS_POINTER[shown]) rig.notice();
				},
				(260 * character.tempo) / character.curiosity,
			);
		}
	};

	let detachPointer: (() => void) | undefined;
	const updateActivity = () => {
		const active = awake();
		if (!active) {
			detachPointer?.();
			detachPointer = undefined;
			stopTimers();
			dropPointer();
			rect = null;
			measuredAt = Number.NEGATIVE_INFINITY;
			// A cheer nobody saw is over.
			shown = wanted;
		} else detachPointer ??= watchPointer(followPointer);
		apply();
		rig.setActive(active);
	};

	updateActivity();
	const detachVisibility = watchVisibility(node, onScreen => {
		visible = onScreen;
		updateActivity();
	});
	const touch = () => rig.touch();
	node.addEventListener("pointerdown", touch);
	reduced?.addEventListener?.("change", updateActivity);
	document.addEventListener("visibilitychange", updateActivity);

	return {
		update(next, sleeping = false) {
			const before = wanted;
			wanted = next;
			asleep = sleeping;
			clearTimeout(cheerTimer);
			cheerTimer = undefined;
			// A run that ended with nothing wrong and nobody needed: a short cheer, then rest.
			if (before === "thinking" && next === "idle" && !asleep && awake()) {
				shown = "happy";
				cheerTimer = setTimeout(() => {
					cheerTimer = undefined;
					shown = wanted;
					apply();
				}, CHEER_MS);
			} else shown = next;
			apply();
		},
		dispose() {
			delete node.dataset.faceLive;
			detachVisibility();
			detachPointer?.();
			stopTimers();
			rig.dispose();
			node.removeEventListener("pointerdown", touch);
			reduced?.removeEventListener?.("change", updateActivity);
			document.removeEventListener("visibilitychange", updateActivity);
		},
	};
}
