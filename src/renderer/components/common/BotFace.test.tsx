import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act, Profiler } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AVATAR_COLORS, AVATAR_SHAPES } from "../../../shared/bot-avatar";
import { faceDrawing, faceTraits, REST_FACE_POSE } from "../../lib/bot-face";
import { AvatarPerformance, presencePose } from "../../lib/bot-face-acting";
import { FaceLife, type FaceMood, faceCharacter, type LifeFrame } from "../../lib/bot-face-life";
import { attachBotFace, CHEER_MS } from "../../lib/bot-face-motion";
import { AvatarDynamics, activeFaceCount, faceLoopRunning } from "../../lib/bot-face-rig";
import { BotAvatar } from "../bots/BotAvatar";
import { BotFace } from "./BotFace";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: (now: number) => void) => setTimeout(() => callback(performance.now()), 16);
globals.cancelAnimationFrame = (id: number) => clearTimeout(id);

let root: Root | null = null;
let host: HTMLElement;

async function mount(element: React.ReactNode): Promise<HTMLElement> {
	host = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(host as never);
	root = createRoot(host as unknown as Element);
	await act(async () => root?.render(element));
	return host;
}

function reducedMotion(matches: boolean) {
	(window as unknown as Record<string, unknown>).matchMedia = () => ({
		matches,
		addEventListener() {},
		removeEventListener() {},
	});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	host?.remove();
	vi.useRealTimers();
	Object.defineProperty(document, "hidden", { configurable: true, value: false });
	delete globals.IntersectionObserver;
});

/** The four bots of the owner's sidebar. */
const ROSTER = ["bot-yuyu", "bot-momo", "bot-seuput", "bot-hwamulin"];
const HZ = 60;

function live(bot: string, mood: FaceMood = "idle", stream = `${bot}:1`): FaceLife {
	return new FaceLife(faceCharacter(bot), stream, mood);
}

/** Steps `life` for `seconds`, handing each frame to `each`. */
function run(life: FaceLife, seconds: number, each?: (frame: LifeFrame, at: number) => void, hz = HZ): void {
	for (let i = 0; i < seconds * hz; i++) {
		life.step(1 / hz);
		each?.(life.frame, (i + 1) / hz);
	}
}

/** Every place the eyes settled on, in order. */
function fixations(life: FaceLife, seconds: number, hz = HZ): { x: number; y: number; at: number }[] {
	const seen = [{ x: life.frame.eyeX, y: life.frame.eyeY, at: 0 }];
	run(
		life,
		seconds,
		(frame, at) => {
			const last = seen[seen.length - 1];
			if (frame.eyeX !== last.x || frame.eyeY !== last.y) seen.push({ x: frame.eyeX, y: frame.eyeY, at });
		},
		hz,
	);
	return seen;
}

/** Each blink's start and length in seconds, and how many times the lid closed in it. */
function blinks(life: FaceLife, seconds: number): { at: number; length: number; dips: number }[] {
	const seen: { at: number; length: number; dips: number }[] = [];
	let open = true;
	let closing = false;
	let before = 0;
	run(
		life,
		seconds,
		(frame, at) => {
			const lid = frame.blinkLeft;
			if (lid > 0 && open) seen.push({ at, length: 0, dips: 0 });
			const current = seen[seen.length - 1];
			if (lid > 0) {
				current.length = at - current.at;
				if (lid > before && !closing) current.dips++;
				closing = lid > before;
			} else closing = false;
			open = lid === 0;
			before = lid;
		},
		240,
	);
	return seen;
}

function correlation(a: number[], b: number[]): number {
	const mean = (list: number[]) => list.reduce((sum, value) => sum + value, 0) / list.length;
	const ma = mean(a);
	const mb = mean(b);
	let cross = 0;
	let va = 0;
	let vb = 0;
	for (let i = 0; i < a.length; i++) {
		cross += (a[i] - ma) * (b[i] - mb);
		va += (a[i] - ma) ** 2;
		vb += (b[i] - mb) ** 2;
	}
	return cross / Math.sqrt(va * vb);
}

const part = (node: HTMLElement, name: string) => node.querySelector(`[data-face-part="${name}"]`);

describe("a bot's face", () => {
	it("keeps six distinct silhouettes and their lighting clips when the rig changes pose", async () => {
		reducedMotion(true);
		const page = await mount(
			AVATAR_SHAPES.map(shape => (
				<BotAvatar
					key={shape}
					bot={{ id: "atlas", name: "Atlas", avatarColor: "sky", avatarShape: shape }}
					size={24}
				/>
			)),
		);
		const outlines = new Set<string>();
		for (const [i, node] of [...page.querySelectorAll<HTMLElement>("[data-bot-face]")].entries()) {
			const traits = faceTraits("atlas", AVATAR_SHAPES[i]);
			const rest = faceDrawing(traits, REST_FACE_POSE).body;
			expect(part(node, "body")?.getAttribute("d")).toBe(rest);
			expect(node.style.getPropertyValue("--bot-body")).toBe(AVATAR_COLORS.sky);
			outlines.add(rest);
			const motion = attachBotFace(node, "atlas", "thinking", { traits });
			const moving = faceDrawing(traits, presencePose("thinking", { x: 0, y: 0 })).body;
			expect(moving).not.toBe(rest);
			expect(part(node, "body")?.getAttribute("d")).toBe(moving);
			expect(part(node, "clip")?.getAttribute("d")).toBe(moving);
			motion.dispose();
		}
		expect(outlines.size).toBe(6);
	});
	it("is the same face for the same bot on every device, and another bot's differs", async () => {
		const page = await mount(
			<>
				<BotFace seed="bot-0a1b2c3d4e5f" />
				<BotFace seed="bot-0a1b2c3d4e5f" />
				<BotFace seed="bot-ffeeddccbbaa" />
			</>,
		);
		const faces = [...page.querySelectorAll("[data-bot-face]")] as HTMLElement[];
		const look = (face: HTMLElement) =>
			["body", "left", "right"].map(name => part(face, name)?.getAttribute("d")).join("|") +
			part(face, "body")?.getAttribute("fill");
		expect(look(faces[0])).toBe(look(faces[1]));
		expect(look(faces[2])).not.toBe(look(faces[0]));
		const roster = Array.from({ length: 24 }, (_, i) => JSON.stringify(faceTraits(`bot-${i}`)));
		expect(new Set(roster).size).toBe(24);
	});

	it("keeps the permanent face and status mark after restoring an old pictured bot", async () => {
		const legacy = { id: "bot-1", name: "Ada", picture: "data:image/png;base64,AAAA" };
		const page = await mount(<BotAvatar bot={legacy} mark="needsYou" />);
		expect(page.querySelector("img")).toBeNull();
		expect(page.querySelector("[data-bot-face]")?.getAttribute("data-bot-face")).toBe(legacy.id);
		expect(page.querySelector('[data-bot-mark="needsYou"]')).not.toBeNull();
	});

	it("is two eyes on matte clay: no mouth, cheeks, glossy highlight or sparkle", async () => {
		const page = await mount(<BotFace seed="bot-1" presence="happy" />);
		const face = page.querySelector("[data-bot-face]") as HTMLElement;
		expect(face.querySelectorAll("[data-face-part]")).toHaveLength(6);
		expect(face.querySelectorAll("path")).toHaveLength(4);
		const css = readFileSync(new URL("../../styles/bot-face.css", import.meta.url), "utf8");
		expect(`${face.innerHTML}${css}`).not.toMatch(/mouth|cheek|spark|flash|pink/);
	});

	it("shows its state's eyes in one cut under reduced motion, without a frame", async () => {
		vi.useFakeTimers();
		reducedMotion(true);
		const page = await mount(<BotFace seed="bot-1" />);
		const node = page.querySelector("[data-bot-face]") as HTMLElement;
		const motion = attachBotFace(node, "bot-1", "troubled");
		const still = (presence: "troubled" | "thinking") =>
			faceDrawing(faceTraits("bot-1"), presencePose(presence, { x: 0, y: 0 }));
		expect(part(node, "left")?.getAttribute("d")).toBe(still("troubled").left.path);
		motion.update("thinking");
		vi.advanceTimersByTime(5000);
		expect(part(node, "body")?.getAttribute("d")).toBe(still("thinking").body);
		expect(part(node, "left")?.getAttribute("d")).toBe(still("thinking").left.path);
		expect(node.querySelector<HTMLElement>(".omp-face-head")?.style.transform).toBe(still("thinking").transform);
		// No breath, no drift, no frame asked for, no timer kept.
		for (const layer of ["breath", "gaze", "ground", "aura"])
			expect(node.querySelector(`.omp-face-${layer}`)?.getAttribute("style") ?? "").toBe("");
		expect(activeFaceCount()).toBe(0);
		expect(faceLoopRunning()).toBe(false);
		expect(vi.getTimerCount()).toBe(0);
		expect(node.dataset.faceLive).toBeUndefined();
		motion.dispose();
	});

	it("keeps no timer or frame overnight and resumes with a single frame loop", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const page = await mount(<BotFace seed="bot-1" />);
		const node = page.querySelector("[data-bot-face]") as HTMLElement;
		const motion = attachBotFace(node, "bot-1", "idle");
		vi.advanceTimersByTime(2000);
		expect(activeFaceCount()).toBe(1);
		Object.defineProperty(document, "hidden", { configurable: true, value: true });
		document.dispatchEvent(new Event("visibilitychange"));
		expect(vi.getTimerCount()).toBe(0);
		expect(activeFaceCount()).toBe(0);
		expect(faceLoopRunning()).toBe(false);
		expect(node.dataset.faceLive).toBeUndefined();
		expect(node.querySelector(".omp-face-breath")?.getAttribute("style") ?? "").toBe("");
		// The state still reads, settled in one cut: the thinking squint, not the rest pose, and it stays put.
		motion.update("thinking");
		const hidden = node.innerHTML;
		expect(part(node, "left")?.getAttribute("d")).toBe(
			faceDrawing(faceTraits("bot-1"), presencePose("thinking", { x: 0, y: 0 })).left.path,
		);
		vi.advanceTimersByTime(8 * 60 * 60 * 1000);
		expect(node.innerHTML).toBe(hidden);
		expect(vi.getTimerCount()).toBe(0);
		Object.defineProperty(document, "hidden", { configurable: true, value: false });
		document.dispatchEvent(new Event("visibilitychange"));
		expect(node.dataset.faceLive).toBe("thinking");
		expect(activeFaceCount()).toBe(1);
		vi.advanceTimersByTime(16);
		expect(vi.getTimerCount()).toBe(1);
		expect(node.innerHTML).not.toBe(hidden);
		motion.dispose();
		expect(faceLoopRunning()).toBe(false);
	});

	it("bounds a long frame gap even when the OS suspended painting without hiding the page", () => {
		const overnight = 8 * 60 * 60;
		const step = (seconds: number) => {
			const life = live("bot-1");
			const dynamics = new AvatarDynamics(faceCharacter("bot-1"));
			dynamics.retarget(presencePose("thinking", { x: 0.9, y: 0.2 }));
			life.step(seconds);
			dynamics.step(seconds);
			return { frame: life.frame, pose: dynamics.pose, velocity: dynamics.velocity };
		};
		expect(step(overnight)).toEqual(step(0.1));

		// A transient reaction from before the gap ends without replaying the missed frames.
		const dynamics = new AvatarDynamics(faceCharacter("bot-1"));
		const director = new AvatarPerformance(dynamics, 1, 0, 1);
		director.update("thinking", true);
		const spring = vi.spyOn(dynamics, "step");
		expect(director.step(overnight)).toBe(false);
		expect(spring).not.toHaveBeenCalled();
		expect(dynamics.pose).toEqual(presencePose("thinking", { x: 0, y: 0 }));
	});

	it("pauses off screen and resumes in view, through one shared observer", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const observers: { report: (entries: { target: Element; isIntersecting: boolean }[]) => void }[] = [];
		globals.IntersectionObserver = class {
			constructor(report: (entries: { target: Element; isIntersecting: boolean }[]) => void) {
				observers.push({ report });
			}
			observe() {}
			unobserve() {}
			disconnect() {}
		};
		const page = await mount(
			<>
				<BotFace seed="a" />
				<BotFace seed="b" />
			</>,
		);
		const nodes = [...page.querySelectorAll<HTMLElement>("[data-bot-face]")];
		const motions = nodes.map(node => attachBotFace(node, node.dataset.botFace!, "idle"));
		expect(observers).toHaveLength(1);
		expect(activeFaceCount()).toBe(2);
		observers[0].report([{ target: nodes[0] as unknown as Element, isIntersecting: false }]);
		expect(activeFaceCount()).toBe(1);
		const paused = nodes[0].innerHTML;
		vi.advanceTimersByTime(3000);
		expect(nodes[0].innerHTML).toBe(paused);
		observers[0].report([{ target: nodes[1] as unknown as Element, isIntersecting: false }]);
		expect(activeFaceCount()).toBe(0);
		expect(vi.getTimerCount()).toBe(0);
		observers[0].report([{ target: nodes[0] as unknown as Element, isIntersecting: true }]);
		expect(activeFaceCount()).toBe(1);
		vi.advanceTimersByTime(3000);
		expect(nodes[0].innerHTML).not.toBe(paused);
		for (const motion of motions) motion.dispose();
	});

	it("steps every awake face in one shared frame loop and never re-renders React", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		let commits = 0;
		const page = await mount(
			<Profiler id="faces" onRender={() => commits++}>
				{ROSTER.map(bot => (
					<BotFace key={bot} seed={bot} />
				))}
			</Profiler>,
		);
		const nodes = [...page.querySelectorAll<HTMLElement>("[data-bot-face]")];
		const requested = vi.spyOn(globalThis, "requestAnimationFrame");
		const motions = nodes.map(node => attachBotFace(node, node.dataset.botFace!, "idle"));
		expect(commits).toBe(1);
		const seen = nodes.map(() => new Set<string>());
		const frames = 600;
		for (let i = 0; i < frames; i++) {
			vi.advanceTimersByTime(16);
			// One pending frame for all four faces, and nothing else scheduled.
			expect(vi.getTimerCount()).toBe(1);
			nodes.forEach((node, at) => {
				seen[at].add(
					`${part(node, "left")?.getAttribute("transform")}|${node.querySelector<HTMLElement>(".omp-face-breath")?.style.transform}`,
				);
			});
		}
		expect(activeFaceCount()).toBe(4);
		expect(requested.mock.calls.length).toBeLessThanOrEqual(frames + 1);
		// Ten seconds of life on every face, written straight to the DOM.
		for (const frames of seen) expect(frames.size).toBeGreaterThan(300);
		expect(commits).toBe(1);
		for (const motion of motions) motion.dispose();
		expect(activeFaceCount()).toBe(0);
		expect(vi.getTimerCount()).toBe(0);
		// A disposed face is the drawn one again, without the engine's transforms.
		expect(nodes[0].querySelector(".omp-face-breath")?.getAttribute("style") ?? "").toBe("");
		requested.mockRestore();
	});

	it("breathes on a quiet step and asks for no frame while settled, and moves on frames when its state changes", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const page = await mount(<BotFace seed="bot-1" />);
		const node = page.querySelector<HTMLElement>("[data-bot-face]")!;
		const breath = node.querySelector<HTMLElement>(".omp-face-breath")!;
		// A paused bot: no glance and no blink, only its breath.
		const motion = attachBotFace(node, "bot-1", "idle", { asleep: true, stream: "settled" });
		const requested = vi.spyOn(globalThis, "requestAnimationFrame");
		try {
			vi.advanceTimersByTime(3000);
			requested.mockClear();
			const shapes = new Set<string>();
			for (let i = 0; i < 5000 / 16; i++) {
				vi.advanceTimersByTime(16);
				expect(vi.getTimerCount()).toBe(1);
				shapes.add(breath.style.transform);
			}
			expect(requested).not.toHaveBeenCalled();
			expect(faceLoopRunning()).toBe(true);
			// Never a still picture: about one breath shape per step, ten a second.
			expect(shapes.size).toBeGreaterThan(40);
			expect(shapes.size).toBeLessThanOrEqual(51);
			// Woken, its eyes open on animation frames.
			motion.update("idle", false);
			vi.advanceTimersByTime(16);
			expect(requested).toHaveBeenCalled();
		} finally {
			requested.mockRestore();
			motion.dispose();
		}
		expect(faceLoopRunning()).toBe(false);
	});

	it("steps every face ten times a second in an unfocused window, without asking for a frame", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		Object.defineProperty(document, "hasFocus", { configurable: true, value: () => false });
		try {
			const page = await mount(ROSTER.map(bot => <BotFace key={bot} seed={bot} />));
			const nodes = [...page.querySelectorAll<HTMLElement>("[data-bot-face]")];
			const requested = vi.spyOn(globalThis, "requestAnimationFrame");
			const motions = nodes.map(node => attachBotFace(node, node.dataset.botFace!, "thinking"));
			try {
				const seen = nodes.map(() => new Set<string>());
				for (let i = 0; i < 1000; i++) {
					vi.advanceTimersByTime(10);
					nodes.forEach((node, at) => {
						seen[at].add(
							`${part(node, "left")?.getAttribute("transform")}|${node.querySelector<HTMLElement>(".omp-face-breath")?.style.transform}`,
						);
					});
				}
				expect(requested).not.toHaveBeenCalled();
				// Ten seconds at ten steps a second: about a hundred shapes per face, all still alive.
				for (const frames of seen) expect(frames.size).toBeGreaterThan(80);
				for (const frames of seen) expect(frames.size).toBeLessThanOrEqual(102);
			} finally {
				requested.mockRestore();
				for (const motion of motions) motion.dispose();
			}
		} finally {
			delete (document as unknown as Record<string, unknown>).hasFocus;
		}
	});

	it("uses independent lighting for each copy and keeps the custom body fill", async () => {
		const page = await mount(
			<>
				<BotFace seed="a" size={24} />
				<BotFace color="var(--sc-text-muted)" seed="a" size={80} />
			</>,
		);
		const faces = [...page.querySelectorAll<HTMLElement>("[data-bot-face]")];
		const ids = [...page.querySelectorAll("[id]")].map(element => element.id);
		expect(new Set(ids).size).toBe(ids.length);
		for (const face of faces) {
			const lights = face.querySelectorAll("use[fill]");
			expect(lights).toHaveLength(3);
			for (const light of lights) {
				const gradient = light.getAttribute("fill")?.slice(5, -1);
				expect(face.querySelector(`[id="${gradient}"]`)).not.toBeNull();
			}
		}
		expect(part(faces[1], "body")?.getAttribute("style")).toContain("var(--sc-text-muted)");
	});

	it("follows the pointer with its eyes and head, then finds its own way back", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const page = await mount(<BotFace seed="a" size={80} />);
		const node = page.querySelector<HTMLElement>("[data-bot-face]")!;
		const head = node.querySelector<HTMLElement>(".omp-face-head")!;
		const turn = () => {
			const [, pitch, yaw] = head.style.transform.match(/rotateX\((.+?)deg\) rotateY\((.+?)deg\)/) ?? [];
			return { pitch: Number(pitch), yaw: Number(yaw) };
		};
		vi.spyOn(node, "getBoundingClientRect").mockReturnValue({ left: 0, top: 0, width: 80, height: 80 } as DOMRect);
		const motion = attachBotFace(node, "a", "idle", { stream: "pointer" });
		// Up and to the right of the face.
		window.dispatchEvent(Object.assign(new Event("pointermove"), { clientX: 75, clientY: 10 }));
		vi.advanceTimersByTime(1500);
		for (let i = 0; i < 8; i++) {
			vi.advanceTimersByTime(500);
			expect(turn().yaw).toBeGreaterThan(3);
			expect(turn().pitch).toBeGreaterThan(2);
		}
		const held = part(node, "left")?.getAttribute("transform");
		document.dispatchEvent(new Event("pointerleave"));
		const after = new Set<string>();
		let away = false;
		for (let i = 0; i < 40; i++) {
			vi.advanceTimersByTime(500);
			after.add(head.style.transform);
			away ||= turn().yaw < 1;
		}
		expect(away).toBe(true);
		expect(after.size).toBeGreaterThan(5);
		expect(part(node, "left")?.getAttribute("transform")).not.toBe(held);
		motion.dispose();
	});

	it("shares the short successful finish with CSS, without cheering a pause", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const page = await mount(<BotFace seed="a" />);
		const node = page.querySelector<HTMLElement>("[data-bot-face]")!;
		const motion = attachBotFace(node, "a", "thinking");
		motion.update("idle");
		expect(node.dataset.faceLive).toBe("happy");
		vi.advanceTimersByTime(CHEER_MS);
		expect(node.dataset.faceLive).toBe("idle");
		motion.update("thinking");
		motion.update("idle", true);
		expect(node.dataset.faceLive).toBe("idle");
		motion.dispose();
		expect(node.dataset.faceLive).toBeUndefined();
	});

	it("springs to the same pose at any refresh rate", () => {
		const poses = [30, 60, 120].map(hz => {
			const rig = new AvatarDynamics({ tempo: 1, lookDelayMs: 60, latencyMs: 0 });
			rig.retarget(presencePose("thinking", { x: 0.9, y: 0.2 }));
			for (let i = 0; i < hz / 2; i++) rig.step(1 / hz);
			return rig.pose;
		});
		for (const pose of poses.slice(1))
			for (const key of Object.keys(pose) as (keyof typeof pose)[]) expect(pose[key]).toBeCloseTo(poses[0][key], 3);
	});

	it("moves the eyes first and lets the head and its light follow on a softer spring", () => {
		const dynamics = new AvatarDynamics({ tempo: 1, lookDelayMs: 60, latencyMs: 0 });
		const director = new AvatarPerformance(dynamics, 1, 0, 1);
		const glance = {
			...live("bot-1").frame,
			eyeX: 0.9,
			eyeY: -0.4,
			headX: 0.5,
			headY: -0.2,
			roll: 0,
			open: 0,
			skew: 0,
		};
		expect(director.live(glance)).toBe(true);
		expect(director.live(glance)).toBe(false);
		const reached = (seconds: number) => {
			for (let i = 0; i < seconds * 120; i++) director.step(1 / 120);
			return { eyes: dynamics.pose.gazeX / 0.9, head: dynamics.pose.yaw / 0.5 };
		};
		// A tenth of a second in, the eyes are almost there and the head has barely left.
		const early = reached(0.1);
		expect(early.eyes).toBeGreaterThan(0.9);
		expect(early.head).toBeLessThan(0.2);
		const traits = faceTraits("bot-1");
		expect(faceDrawing(traits, dynamics.pose).light).not.toEqual(faceDrawing(traits, REST_FACE_POSE).light);
		let peak = 0;
		for (let i = 0; i < 20; i++) peak = Math.max(peak, reached(0.1).head);
		// It arrives, having overshot a little on the way: a head, not a servo.
		expect(peak).toBeGreaterThan(1.005);
		expect(dynamics.pose.yaw).toBeCloseTo(0.5, 2);
		expect(dynamics.pose.gazeX).toBeCloseTo(0.9, 3);
	});
});

describe("a bot's own life (lib/bot-face-life.ts)", () => {
	it("gives every bot a temperament of its own, the same on every device", () => {
		const characters = ROSTER.map(bot => faceCharacter(bot));
		expect(characters).toEqual(ROSTER.map(bot => faceCharacter(bot)));
		for (const key of ["tempo", "patience", "curiosity", "reach", "headShare", "blink", "breath", "sway"] as const)
			expect(new Set(characters.map(character => character[key])).size).toBe(ROSTER.length);
	});

	it("never has two bots side by side look the same way or move on the same beat", () => {
		const lives = ROSTER.map(bot => live(bot));
		const tracks = lives.map(() => ({ x: [] as number[], y: [] as number[], breath: [] as number[] }));
		const shots: string[][] = [];
		const closed = lives.map(() => [] as number[]);
		for (let i = 0; i <= 120 * HZ; i++) {
			// The owner's four moments: 0 s, 1.5 s, 3 s and 4.5 s.
			if ([0, 1.5, 3, 4.5].includes(i / HZ))
				shots.push(lives.map(life => `${life.frame.eyeX.toFixed(3)},${life.frame.eyeY.toFixed(3)}`));
			lives.forEach((life, at) => {
				life.step(1 / HZ);
				tracks[at].x.push(life.frame.eyeX);
				tracks[at].y.push(life.frame.eyeY);
				tracks[at].breath.push(life.frame.breath);
				closed[at].push(life.frame.blinkLeft > 0.5 ? 1 : 0);
			});
		}
		// At each moment the four look four different ways, and none of them holds one place throughout.
		for (const shot of shots) expect(new Set(shot).size).toBe(ROSTER.length);
		for (let bot = 0; bot < ROSTER.length; bot++)
			expect(new Set(shots.map(shot => shot[bot])).size).toBeGreaterThan(1);
		for (let a = 0; a < ROSTER.length; a++)
			for (let b = a + 1; b < ROSTER.length; b++) {
				expect(Math.abs(correlation(tracks[a].x, tracks[b].x))).toBeLessThan(0.25);
				expect(Math.abs(correlation(tracks[a].y, tracks[b].y))).toBeLessThan(0.25);
				expect(Math.abs(correlation(tracks[a].breath, tracks[b].breath))).toBeLessThan(0.25);
				// Their lids are almost never down together.
				const together = closed[a].filter((lid, at) => lid && closed[b][at]).length;
				const either = closed[a].filter((lid, at) => lid || closed[b][at]).length;
				expect(together / either).toBeLessThan(0.1);
			}
	});

	it("makes two copies of one bot the same character doing different things", () => {
		const first = fixations(live("bot-yuyu", "idle", "bot-yuyu:1"), 60);
		const again = fixations(live("bot-yuyu", "idle", "bot-yuyu:1"), 60);
		const second = fixations(live("bot-yuyu", "idle", "bot-yuyu:2"), 60);
		expect(again).toEqual(first);
		expect(second.slice(0, 8)).not.toEqual(first.slice(0, 8));
		const shared = second.filter(spot => first.some(other => other.x === spot.x && other.y === spot.y));
		expect(shared).toHaveLength(0);
	});

	it("keeps finding new places to look, all around, with unequal pauses and no period", () => {
		for (const bot of ROSTER) {
			const seen = fixations(live(bot), 300);
			expect(seen.length).toBeGreaterThan(90);
			// No fixed list of places: every fixation is a point of its own.
			expect(new Set(seen.map(spot => `${spot.x},${spot.y}`)).size).toBe(seen.length);
			const far = seen.filter(spot => Math.hypot(spot.x, spot.y) > 0.3);
			for (const [sx, sy] of [
				[1, 1],
				[1, -1],
				[-1, 1],
				[-1, -1],
			])
				expect(far.filter(spot => spot.x * sx > 0 && spot.y * sy > 0).length).toBeGreaterThan(4);
			// And often straight at the person.
			expect(seen.filter(spot => Math.hypot(spot.x, spot.y) < 0.15).length).toBeGreaterThan(10);
			for (const spot of seen) expect(Math.hypot(spot.x, spot.y)).toBeLessThanOrEqual(1.1501);
			const pauses = seen.slice(1).map((spot, at) => spot.at - seen[at].at);
			expect(new Set(pauses.map(pause => pause.toFixed(2))).size).toBeGreaterThan(40);
			expect(Math.min(...pauses)).toBeLessThan(0.8);
			expect(Math.max(...pauses)).toBeGreaterThan(4);
			// Ten spread-out time windows, ten different mean directions.
			const windows = Array.from({ length: 10 }, (_, at) => seen.filter(spot => Math.floor(spot.at / 30) === at));
			const means = windows.map(spots => (spots.reduce((sum, spot) => sum + spot.x, 0) / spots.length).toFixed(2));
			expect(new Set(means).size).toBeGreaterThan(7);
		}
	});

	it("takes its decisions on its own clock, whatever the display's refresh rate", () => {
		const at60 = fixations(live("bot-momo"), 40, 60).map(({ x, y }) => ({ x, y }));
		const at144 = fixations(live("bot-momo"), 40, 144).map(({ x, y }) => ({ x, y }));
		expect(at144.slice(0, 15)).toEqual(at60.slice(0, 15));
	});

	it("says when its next glance or blink is due, so a timed step never starts one late", () => {
		const shown = (frame: LifeFrame) =>
			[frame.eyeX, frame.eyeY, frame.headX, frame.headY, frame.blinkLeft, frame.blinkRight].join();
		for (const mood of ["idle", "thinking", "waiting"] as const) {
			const life = live("bot-momo", mood, `due:${mood}`);
			for (let decision = 0; decision < 20; decision++) {
				// Through a blink under way it reads 0: the rig keeps it on frames.
				while (life.due === 0) life.step(1 / 60);
				const due = life.due;
				const before = shown(life.frame);
				let left = due - 0.002;
				while (left > 0) {
					life.step(Math.min(0.1, left));
					left -= 0.1;
				}
				expect(shown(life.frame)).toBe(before);
				life.step(0.003);
				expect(shown(life.frame) !== before || life.due === 0).toBe(true);
			}
		}
		expect(live("bot-momo", "asleep").due).toBe(Number.POSITIVE_INFINITY);
	});

	it("blinks at uneven intervals: single, double and slow", () => {
		for (const bot of ROSTER) {
			const seen = blinks(live(bot), 600);
			expect(seen.length).toBeGreaterThan(60);
			expect(seen.filter(blink => blink.dips === 1 && blink.length < 0.4).length).toBeGreaterThan(20);
			expect(seen.filter(blink => blink.dips === 2).length).toBeGreaterThan(4);
			expect(seen.filter(blink => blink.dips === 1 && blink.length > 0.48).length).toBeGreaterThan(2);
			const gaps = seen.slice(1).map((blink, at) => blink.at - seen[at].at);
			const mean = gaps.reduce((sum, gap) => sum + gap, 0) / gaps.length;
			const spread = Math.sqrt(gaps.reduce((sum, gap) => sum + (gap - mean) ** 2, 0) / gaps.length);
			expect(spread / mean).toBeGreaterThan(0.35);
			expect(Math.max(...gaps) / Math.min(...gaps)).toBeGreaterThan(4);
		}
	});

	it("breathes without a period: no two breaths the same depth or length", () => {
		const life = live("bot-seuput");
		const peaks: { at: number; depth: number }[] = [];
		let before = life.frame.breath;
		let rising = false;
		run(life, 240, (frame, at) => {
			if (rising && frame.breath < before) peaks.push({ at, depth: before });
			rising = frame.breath > before;
			before = frame.breath;
		});
		const depths = peaks.map(peak => peak.depth).filter(depth => depth > 0.3);
		expect(depths.length).toBeGreaterThan(30);
		expect(new Set(depths.map(depth => depth.toFixed(3))).size).toBeGreaterThan(depths.length * 0.9);
		expect(Math.max(...depths) - Math.min(...depths)).toBeGreaterThan(0.3);
	});

	it("lives each state differently: reading while working, facing the person who is needed", () => {
		const measure = (mood: FaceMood) => {
			let front = 0;
			let down = 0;
			let frames = 0;
			let glances = 0;
			let lids = 0;
			let breath = 0;
			for (const bot of ROSTER) {
				const life = live(bot, mood);
				glances += fixations(life, 300).length;
				lids += blinks(live(bot, mood), 300).length;
				run(live(bot, mood), 300, frame => {
					frames++;
					if (Math.hypot(frame.eyeX, frame.eyeY) < 0.2) front++;
					if (frame.eyeY > 0.05) down++;
					breath = Math.max(breath, Math.abs(frame.breath));
				});
			}
			return { front: front / frames, down: down / frames, glances, lids, breath };
		};
		const idle = measure("idle");
		const working = measure("thinking");
		const needsYou = measure("waiting");
		const failed = measure("troubled");
		const paused = measure("asleep");
		// Working: far more, shorter fixations along lines below the middle, and fewer blinks.
		expect(working.glances).toBeGreaterThan(idle.glances * 2);
		expect(working.down).toBeGreaterThan(idle.down + 0.2);
		expect(working.lids).toBeLessThan(idle.lids * 0.85);
		// Needs you: at the person most of the time.
		expect(needsYou.front).toBeGreaterThan(0.6);
		expect(needsYou.front).toBeGreaterThan(idle.front * 1.6);
		// Failed: averted and blinking more.
		expect(failed.down).toBeGreaterThan(idle.down + 0.1);
		expect(failed.lids).toBeGreaterThan(idle.lids * 1.2);
		// Paused: only a slow, deep breath.
		expect(paused.glances).toBe(ROSTER.length);
		expect(paused.lids).toBe(0);
		expect(paused.breath).toBeGreaterThan(idle.breath);
	});

	it("turns a change of state into behaviour at once, from wherever it was", () => {
		const life = live("bot-hwamulin", "idle");
		run(life, 5);
		life.setMood("thinking");
		const working = fixations(life, 20);
		expect(working[1].at).toBeLessThan(0.5);
		expect(working.length).toBeGreaterThan(20);
		life.setMood("asleep");
		expect(life.frame).toMatchObject({ eyeX: 0, eyeY: 0, headX: 0, headY: 0, roll: 0 });
		life.setMood("idle");
		expect(fixations(life, 20).length).toBeGreaterThan(3);
	});

	it("follows a pointer with the eyes at once and the head after a pause, then comes back by itself", () => {
		const life = live("bot-momo");
		const pointer = { x: 0.8, y: -0.5 };
		life.attend(pointer);
		life.step(1 / HZ);
		expect(life.frame).toMatchObject({ eyeX: 0.8, eyeY: -0.5 });
		const headBefore = { x: life.frame.headX, y: life.frame.headY };
		expect(headBefore.x / 0.8).not.toBeCloseTo(faceCharacter("bot-momo").headShare, 3);
		run(life, 1);
		expect(life.frame.headX).toBeCloseTo(0.8 * faceCharacter("bot-momo").headShare, 6);
		// It tracks the pointer wherever it goes, without glancing away.
		life.attend({ x: -0.6, y: 0.3 });
		run(life, 6, frame => expect(frame).toMatchObject({ eyeX: -0.6, eyeY: 0.3 }));
		life.attend(null);
		const after = fixations(life, 30);
		expect(after[0]).toMatchObject({ x: -0.6, y: 0.3 });
		expect(after[1].at).toBeGreaterThan(0.2);
		expect(after[1].at).toBeLessThan(0.8);
		expect(after.length).toBeGreaterThan(5);
	});
});

describe("a bot's face stylesheet (styles/bot-face.css)", () => {
	const css = readFileSync(new URL("../../styles/bot-face.css", import.meta.url), "utf8");
	const mood = (node: HTMLElement) => node.querySelector("[data-bot-face]")?.getAttribute("data-face-mood");

	it("acts out its bot's state: free, working, needs you, paused, failed", async () => {
		const bot = { id: "bot-1", name: "Ada" };
		const page = await mount(
			<>
				<BotAvatar bot={bot} />
				<BotAvatar bot={bot} working />
				<BotAvatar bot={bot} mark="needsYou" working />
				<BotAvatar bot={bot} mark="paused" working />
				<BotAvatar bot={bot} mark="failed" />
			</>,
		);
		const moods = [...page.querySelectorAll("[data-bot-avatar]")].map(node => mood(node as HTMLElement));
		expect(moods).toEqual(["idle", "thinking", "waiting", "asleep", "troubled"]);
		// The face's life waits for the rig, which never loads in a test run.
		expect(page.querySelector("[data-face-live]")).toBeNull();
	});

	it("holds no keyframes, no animation and no per-bot clock: the life is the engine's", async () => {
		expect(css).not.toMatch(/@keyframes|animation|--bot-phase|--bot-tempo|--bot-look/);
		const page = await mount(<BotFace seed="bot-1" presence="thinking" />);
		expect(page.querySelector("[data-bot-face]")?.getAttribute("style")).not.toMatch(/--bot-(phase|tempo)/);
	});

	it("rests the hover under reduced motion", () => {
		const block = css.match(/@media \(prefers-reduced-motion: reduce\)\s*\{([\s\S]*?)\n\}/)?.[1] ?? "";
		expect(block).toContain("[data-bot-face] *");
		expect(block).toContain("transition: none !important");
	});

	it("wraps the contours in the layers the engine moves, which React never transforms", async () => {
		const page = await mount(<BotFace seed="bot-1" />);
		const eyes = page.querySelector(".omp-face-hop .omp-face-breath .omp-face-head .omp-face-gaze .omp-face-eyes");
		expect(eyes?.querySelector('[data-face-part="left"]')).not.toBeNull();
		expect(page.querySelector('.omp-face-head [data-face-part="character"]')).not.toBeNull();
		expect(page.querySelector("[data-bot-face] > .omp-face-ground")).not.toBeNull();
		expect(page.querySelector(".omp-face-head > .omp-face-aura")).not.toBeNull();
		for (const layer of page.querySelectorAll(".omp-face-ground, .omp-face-breath, .omp-face-gaze, .omp-face-aura"))
			expect(layer.getAttribute("style")).toBeNull();
	});
});
