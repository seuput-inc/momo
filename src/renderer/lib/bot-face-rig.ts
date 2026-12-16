/**
 * The physical rig under a bot's face (adapted from momobot's `app/src/lib/agents/avatar-rig.ts`, MIT;
 * LICENSES/MIT-momobot.txt): every pose value is a damped spring (`AvatarDynamics`), and one shared animation-frame
 * loop steps every awake face: its life (`bot-face-life.ts`) says where to look, the springs take it there (the eyes
 * fast, the head and its light softly behind them) and the result is written straight to the DOM, never through React.
 * Contours are redrawn only while a spring or a lid moves; breath, sway and the eyes' drift are transforms. A hidden,
 * off-screen or motion-reduced face leaves the loop, and the loop stops with the last one.
 *
 * The loop asks for animation frames only while a face moves (a glance, the head's turn, a blink, a reaction to its
 * state, a pointer or a press) in a focused window. A settled face only breathes, sways and drifts, by a pixel or less
 * at the sizes faces are drawn, so it steps on a timer every `CUE_STEP_MS`, or sooner when its next glance or blink is
 * due (`FaceLife.due`), and an unfocused window steps every face that way, as every loop there does (`cue-clock.ts`).
 * An idle face then wakes the page ten times a second instead of at every vsync (perf audit, Dec 2026).
 */

import { clamp, type FacePose, type FacePresence, type FaceTraits, faceDrawing, REST_FACE_POSE } from "./bot-face";
import { AvatarPerformance, type AvatarTiming } from "./bot-face-acting";
import type { FaceCharacter, FaceLife } from "./bot-face-life";
import { CUE_STEP_MS } from "./cue-clock";

export type AvatarLook = { x: number; y: number };
export type Personality = Pick<FaceCharacter, "tempo" | "lookDelayMs" | "latencyMs">;
type PoseKey = keyof FacePose;
const KEYS = Object.keys(REST_FACE_POSE) as PoseKey[];
const BODY: Partial<Record<PoseKey, true>> = {
	x: true,
	y: true,
	yaw: true,
	pitch: true,
	roll: true,
	stretch: true,
	bend: true,
	crown: true,
};
const SQUASH: Partial<Record<PoseKey, true>> = { y: true, stretch: true, bend: true, crown: true };
/** A jump of the eyes is over in about a tenth of a second. */
const SACCADE_FREQUENCY = 44;

/** Exact damped-spring integration: the result does not depend on the display's refresh rate. */
export function advanceSpring(
	value: number,
	velocity: number,
	target: number,
	seconds: number,
	frequency: number,
	damping: number,
): { value: number; velocity: number } {
	const displacement = value - target;
	const decay = Math.exp(-damping * frequency * seconds);
	if (damping === 1) {
		const c = velocity + frequency * displacement;
		return {
			value: target + decay * (displacement + c * seconds),
			velocity: decay * (velocity - frequency * c * seconds),
		};
	}
	const damped = frequency * Math.sqrt(1 - damping * damping);
	const sin = Math.sin(damped * seconds);
	const cos = Math.cos(damped * seconds);
	return {
		value: target + decay * (displacement * cos + ((velocity + damping * frequency * displacement) / damped) * sin),
		velocity:
			decay *
			(velocity * cos - ((damping * frequency * velocity + frequency * frequency * displacement) / damped) * sin),
	};
}

/** Pure dynamics; scheduling and drawing live below. */
export class AvatarDynamics {
	readonly pose: FacePose = { ...REST_FACE_POSE };
	readonly velocity = Object.fromEntries(KEYS.map(key => [key, 0])) as FacePose;
	#target: FacePose = { ...REST_FACE_POSE };
	#timing: AvatarTiming = { bodyPace: 1, eyePace: 1, bodyDamping: 0.64, headPace: 1, headDamping: 0.84 };
	readonly #personality: Personality;

	constructor(personality: Personality) {
		this.#personality = personality;
	}

	retarget(target: FacePose): boolean {
		const changed = KEYS.some(key => target[key] !== this.#target[key]);
		this.#target = target;
		return changed;
	}

	setTiming(timing: AvatarTiming): void {
		this.#timing = timing;
	}

	settle(): void {
		Object.assign(this.pose, this.#target);
		for (const key of KEYS) this.velocity[key] = 0;
	}

	step(seconds: number): boolean {
		let moving = false;
		const dt = clamp(seconds, 0, 0.1);
		const { tempo, lookDelayMs } = this.#personality;
		for (const key of KEYS) {
			let frequency = 23 / tempo;
			let damping = 1;
			if (key === "yaw" || key === "pitch" || key === "x" || key === "roll") {
				frequency = ((18 - lookDelayMs * 0.065) / tempo) * this.#timing.headPace;
				damping = 0.84;
			} else if (SQUASH[key]) {
				frequency = 18 / tempo;
				damping = 0.64;
			} else if (key === "gazeX" || key === "gazeY") {
				frequency = SACCADE_FREQUENCY / tempo;
			} else if (key === "blinkLeft" || key === "blinkRight") {
				frequency = (key === "blinkLeft" ? 40 : 34) / tempo;
			}
			if (key !== "blinkLeft" && key !== "blinkRight") {
				frequency *= BODY[key] ? this.#timing.bodyPace : this.#timing.eyePace;
				if (SQUASH[key]) damping = this.#timing.bodyDamping;
				else if (BODY[key]) damping = this.#timing.headDamping;
			}
			const next = advanceSpring(this.pose[key], this.velocity[key], this.#target[key], dt, frequency, damping);
			if (Math.abs(next.value - this.#target[key]) < 0.001 && Math.abs(next.velocity) < 0.012) {
				this.pose[key] = this.#target[key];
				this.velocity[key] = 0;
			} else {
				this.pose[key] = next.value;
				this.velocity[key] = next.velocity;
				moving = true;
			}
		}
		return moving;
	}
}

/** A face's step: 0 while it moves, else the seconds until its next glance or blink (`FaceLife.due`). */
type FrameTask = (seconds: number) => number;
const frameTasks = new Set<FrameTask>();
/** Faces that moved on their last step, or were just woken or nudged: they want animation frames. */
const moving = new Set<FrameTask>();
let frameId: number | null = null;
let stepTimer: ReturnType<typeof setTimeout> | null = null;
/** The soonest a settled face's next glance or blink is due, in ms. */
let quietFor = CUE_STEP_MS;
let lastFrame = 0;
/** Like every loop (`cue-clock.ts`): ten frames a second in an unfocused window or under software compositing. */
function held(): boolean {
	return document.hasFocus?.() === false || document.documentElement?.dataset.gpu === "software";
}
function run(now: number) {
	const elapsed = lastFrame ? (now - lastFrame) / 1000 : 1 / 60;
	lastFrame = now;
	let due = Number.POSITIVE_INFINITY;
	for (const task of frameTasks) {
		const next = task(elapsed);
		if (next > 0) {
			moving.delete(task);
			due = Math.min(due, next);
		} else moving.add(task);
	}
	// One more millisecond, so the step lands just past the decision instead of just short of it.
	quietFor = Math.min(CUE_STEP_MS, Math.ceil(due * 1000) + 1);
	schedule();
}
function tick(now: number) {
	frameId = null;
	run(now);
}
function step() {
	stepTimer = null;
	run(performance.now());
}
/** Animation frames while a face moves in a focused window; otherwise one timed step. */
function schedule() {
	if (frameTasks.size === 0) {
		if (frameId !== null) cancelAnimationFrame(frameId);
		if (stepTimer !== null) clearTimeout(stepTimer);
		frameId = stepTimer = null;
		lastFrame = 0;
		return;
	}
	if (moving.size > 0 && !held()) {
		if (stepTimer !== null) clearTimeout(stepTimer);
		stepTimer = null;
		frameId ??= requestAnimationFrame(tick);
		return;
	}
	if (frameId !== null) cancelAnimationFrame(frameId);
	frameId = null;
	stepTimer ??= setTimeout(step, held() ? CUE_STEP_MS : quietFor);
}
/** `task` moves from now on (it woke, or something happened to it): frames from the next one. */
function nudge(task: FrameTask) {
	moving.add(task);
	schedule();
}
function wake(task: FrameTask) {
	frameTasks.add(task);
	nudge(task);
}
function sleep(task: FrameTask) {
	frameTasks.delete(task);
	moving.delete(task);
	schedule();
}

/** Faces in the frame loop: hidden, off-screen and motion-reduced faces must have left it. */
export function activeFaceCount(): number {
	return frameTasks.size;
}

/** Whether the one shared loop is running: asking for a frame, or waiting for its next timed step. */
export function faceLoopRunning(): boolean {
	return frameId !== null || stepTimer !== null;
}

const fixed = (value: number, digits: number) => String(Number(value.toFixed(digits)));

/** Drives the face `BotFace` drew in `node` (its `data-face-part` contours and its wrappers) in place, without React. */
export function createAvatarRig(node: HTMLElement, traits: FaceTraits, character: FaceCharacter, life: FaceLife) {
	const dynamics = new AvatarDynamics(character);
	const director = new AvatarPerformance(dynamics, character.tempo, character.latencyMs, character.side);
	const part = (name: string): SVGElement => {
		const found = node.querySelector<SVGElement>(`[data-face-part="${name}"]`);
		if (!found) throw new Error(`Missing bot face part: ${name}`);
		return found;
	};
	const layer = (name: string): HTMLElement => {
		const found = node.querySelector<HTMLElement>(`.omp-face-${name}`);
		if (!found) throw new Error(`Missing bot face ${name}`);
		return found;
	};
	const head = layer("head");
	const breath = layer("breath");
	const gaze = layer("gaze");
	const ground = layer("ground");
	const aura = layer("aura");
	const body = part("body");
	const clip = part("clip");
	const left = part("left");
	const right = part("right");
	const light = part("light");
	let active = false;
	let redraw = false;
	const drawn: FacePose = { ...REST_FACE_POSE };
	const set = (element: SVGElement, name: string, value: string) => {
		if (element.getAttribute(name) !== value) element.setAttribute(name, value);
	};
	const style = (element: HTMLElement, name: "transform" | "opacity", value: string) => {
		if (element.style[name] !== value) element.style[name] = value;
	};
	/** The contours, the head's turn and where its light falls, from the springs and the lids. */
	const draw = () => {
		Object.assign(drawn, dynamics.pose);
		if (active) {
			drawn.blinkLeft = Math.max(drawn.blinkLeft, life.frame.blinkLeft);
			drawn.blinkRight = Math.max(drawn.blinkRight, life.frame.blinkRight);
		}
		const drawing = faceDrawing(traits, drawn);
		head.style.transform = drawing.transform;
		set(body, "d", drawing.body);
		set(clip, "d", drawing.body);
		set(left, "d", drawing.left.path);
		set(left, "transform", drawing.left.transform);
		set(right, "d", drawing.right.path);
		set(right, "transform", drawing.right.transform);
		set(light, "fx", drawing.light.x);
		set(light, "fy", drawing.light.y);
	};
	/** Breath, sway and drift: transforms and opacity only, on wrappers nothing else writes. */
	const ambient = () => {
		const { breath: air, sway, driftX, driftY } = life.frame;
		style(
			breath,
			"transform",
			`translate(${fixed(sway * 0.8, 2)}%, ${fixed(-air * 2, 2)}%) rotateX(${fixed(air * 2, 2)}deg) rotateY(${fixed(sway * 2.4, 2)}deg) scale(${fixed(1 - air * 0.011, 4)}, ${fixed(1 + air * 0.017, 4)})`,
		);
		style(gaze, "transform", `translate(${fixed(driftX, 2)}%, ${fixed(driftY, 2)}%)`);
		// The contact shadow tightens as the body lifts and leans with the head.
		style(
			ground,
			"transform",
			`translateX(${fixed(sway * 1.4 + dynamics.pose.yaw * 3, 2)}%) scale(${fixed(1 - air * 0.08, 3)}, ${fixed(1 - air * 0.05, 3)})`,
		);
		style(ground, "opacity", fixed(clamp(0.86 - air * 0.14, 0, 1), 2));
		style(aura, "opacity", fixed(clamp(0.76 + air * 0.24, 0, 1), 2));
	};
	const still = () => {
		for (const element of [breath, gaze, ground, aura]) {
			element.style.removeProperty("transform");
			element.style.removeProperty("opacity");
		}
	};
	const frame: FrameTask = seconds => {
		life.step(seconds);
		const turned = director.live(life.frame);
		const moving = director.step(seconds);
		const lids = life.frame.blinkLeft > 0 || life.frame.blinkRight > 0;
		// One more after the last movement, so the settled pose is the one on screen.
		if (turned || moving || lids || redraw) draw();
		redraw = moving || lids;
		ambient();
		return turned || moving || lids ? 0 : life.due;
	};
	return {
		update(next: FacePresence) {
			director.update(next, active);
			if (!active) draw();
			else nudge(frame);
		},
		/** Awake faces live in the frame loop; the others show their state's eyes, straight ahead and still. */
		setActive(next: boolean) {
			if (active === next) return;
			active = next;
			if (active) wake(frame);
			else {
				sleep(frame);
				director.live(null);
				still();
			}
			director.finish();
			draw();
		},
		notice() {
			if (active && director.notice()) nudge(frame);
		},
		touch() {
			if (active && director.touch()) nudge(frame);
		},
		dispose() {
			sleep(frame);
			still();
		},
	};
}
