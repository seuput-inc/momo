import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { faceDrawing, faceTraits, REST_FACE_POSE } from "../../lib/bot-face";
import { presencePose } from "../../lib/bot-face-acting";
import { attachBotFace, CHEER_MS } from "../../lib/bot-face-motion";
import { AvatarDynamics, activeFaceCount } from "../../lib/bot-face-rig";
import { BotAvatar } from "../bots/BotAvatar";
import { BotFace, faceClock } from "./BotFace";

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

async function mount(element: React.ReactElement): Promise<HTMLElement> {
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
});

const part = (node: HTMLElement, name: string) => node.querySelector(`[data-face-part="${name}"]`);

describe("a bot's face", () => {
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
		expect(face.querySelectorAll("[data-face-part]")).toHaveLength(5);
		expect(face.querySelectorAll("path")).toHaveLength(4);
		const css = readFileSync(new URL("../../styles/bot-face.css", import.meta.url), "utf8");
		expect(`${face.innerHTML}${css}`).not.toMatch(/mouth|cheek|spark|flash|pink/);
	});

	it("shows its state's eyes in one cut under reduced motion, without a frame", async () => {
		reducedMotion(true);
		const page = await mount(<BotFace seed="bot-1" />);
		const node = page.querySelector("[data-bot-face]") as HTMLElement;
		const motion = attachBotFace(node, "bot-1", "troubled");
		const still = (presence: "troubled" | "thinking") =>
			faceDrawing(faceTraits("bot-1"), presencePose(presence, { x: 0, y: 0 }));
		expect(part(node, "left")?.getAttribute("d")).toBe(still("troubled").left.path);
		motion.update("thinking");
		expect(part(node, "body")?.getAttribute("d")).toBe(still("thinking").body);
		expect(part(node, "left")?.getAttribute("d")).toBe(still("thinking").left.path);
		expect(activeFaceCount()).toBe(0);
		expect(node.dataset.faceLive).toBeUndefined();
		motion.dispose();
	});

	it("keeps no timer and no frame while its window is hidden", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		Object.defineProperty(document, "hidden", { configurable: true, value: true });
		const page = await mount(<BotFace seed="bot-1" />);
		const node = page.querySelector("[data-bot-face]") as HTMLElement;
		const motion = attachBotFace(node, "bot-1", "idle");
		motion.update("thinking");
		motion.update("idle");
		expect(vi.getTimerCount()).toBe(0);
		expect(activeFaceCount()).toBe(0);
		expect(node.dataset.faceLive).toBeUndefined();
		// The state still reads, settled in one cut: the thinking squint, not the rest pose.
		motion.update("thinking");
		expect(vi.getTimerCount()).toBe(0);
		expect(part(node, "left")?.getAttribute("d")).not.toBe(
			faceDrawing(faceTraits("bot-1"), REST_FACE_POSE).left.path,
		);
		Object.defineProperty(document, "hidden", { configurable: true, value: false });
		document.dispatchEvent(new Event("visibilitychange"));
		expect(node.dataset.faceLive).toBe("thinking");
		motion.dispose();
	});

	it("moves while awake and then settles, leaving the frame queue", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const page = await mount(<BotFace seed="bot-1" />);
		const node = page.querySelector("[data-bot-face]") as HTMLElement;
		const motion = attachBotFace(node, "bot-1", "idle");
		motion.update("waiting");
		expect(activeFaceCount()).toBe(1);
		const rest = faceDrawing(faceTraits("bot-1"), REST_FACE_POSE).body;
		vi.advanceTimersByTime(3000);
		expect(activeFaceCount()).toBe(0);
		expect(part(node, "body")?.getAttribute("d")).not.toBe(rest);
		motion.dispose();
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

	it("varies glances per bot including rests without scheduling idle work", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const page = await mount(
			<>
				<BotFace seed="a" />
				<BotFace seed="b" />
				<BotFace seed="a" />
			</>,
		);
		const sequences = [...page.querySelectorAll<HTMLElement>("[data-bot-face]")].map(node => {
			const motion = attachBotFace(node, node.dataset.botFace!, "idle");
			const gaze = node.querySelector<HTMLElement>(".omp-face-gaze")!;
			const sample = () => {
				gaze.dispatchEvent(Object.assign(new Event("animationiteration"), { animationName: "omp-face-glance" }));
				return Number.parseFloat(gaze.style.getPropertyValue("--bot-look-x"));
			};
			const sequence = Array.from({ length: 32 }, sample);
			motion.dispose();
			expect(sample()).toBe(sequence.at(-1));
			return sequence;
		});
		expect(sequences[0]).toEqual(sequences[2]);
		expect(sequences[1]).not.toEqual(sequences[0]);
		expect(sequences[0]).toContain(0);
		expect(Math.min(...sequences[0])).toBeLessThan(0);
		expect(Math.max(...sequences[0])).toBeGreaterThan(0);
		expect(vi.getTimerCount()).toBe(0);
		expect(activeFaceCount()).toBe(0);
	});

	it("turns the head with the pointer and settles back when it leaves", async () => {
		vi.useFakeTimers();
		reducedMotion(false);
		const page = await mount(<BotFace seed="a" size={80} />);
		const node = page.querySelector<HTMLElement>("[data-bot-face]")!;
		const head = node.querySelector<HTMLElement>(".omp-face-head")!;
		vi.spyOn(node, "getBoundingClientRect").mockReturnValue({ left: 0, top: 0, width: 80, height: 80 } as DOMRect);
		const motion = attachBotFace(node, "a", "idle");
		const rest = head.style.transform;
		window.dispatchEvent(Object.assign(new Event("pointermove"), { clientX: 75, clientY: 10 }));
		vi.advanceTimersByTime(2200);
		expect(node.hasAttribute("data-face-tracking")).toBe(true);
		expect(head.style.transform).toMatch(/rotateX\([1-9].*rotateY\([1-9]/);
		document.dispatchEvent(new Event("pointerleave"));
		vi.advanceTimersByTime(2200);
		expect(node.hasAttribute("data-face-tracking")).toBe(false);
		expect(head.style.transform).toBe(rest);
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
		node.dataset.faceMood = "asleep";
		motion.update("idle");
		expect(node.dataset.faceLive).toBe("idle");
		motion.dispose();
		expect(node.dataset.faceLive).toBeUndefined();
	});

	it("springs to the same pose at any refresh rate", () => {
		const poses = [30, 60, 120].map(hz => {
			const rig = new AvatarDynamics({ tempo: 1, lookDelayMs: 60, latencyMs: 0 });
			rig.retarget(presencePose("thinking", { x: 0.9, y: 0.2 }));
			rig.blink();
			for (let i = 0; i < hz / 2; i++) rig.step(1 / hz);
			return rig.pose;
		});
		for (const pose of poses.slice(1))
			for (const key of Object.keys(pose) as (keyof typeof pose)[]) expect(pose[key]).toBeCloseTo(poses[0][key], 3);
	});
});

describe("a bot's face between the rig's moves (styles/bot-face.css)", () => {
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
		// The CSS life waits for the rig, which never loads in a test run.
		expect(page.querySelector("[data-face-live]")).toBeNull();
	});

	it("gives each bot its own clock, so two faces side by side never blink together", async () => {
		const page = await mount(
			<>
				<BotAvatar bot={{ id: "bot-yuyu", name: "유유" }} />
				<BotAvatar bot={{ id: "bot-momo", name: "모모" }} />
				<BotAvatar bot={{ id: "bot-yuyu", name: "유유" }} />
			</>,
		);
		const clocks = ([...page.querySelectorAll("[data-bot-face]")] as HTMLElement[]).map(face => [
			face.style.getPropertyValue("--bot-phase"),
			face.style.getPropertyValue("--bot-tempo"),
		]);
		expect(clocks[0]).toEqual(clocks[2]);
		expect(clocks[0]).not.toEqual(clocks[1]);
		for (let i = 0; i < 40; i++) {
			const { "--bot-phase": phase, "--bot-tempo": tempo } = faceClock(`bot-${i}`);
			expect(phase).toMatch(/^-\d+ms$/);
			expect(Number.parseInt(phase.slice(1), 10)).toBeLessThan(12_000);
			expect(Number(tempo)).toBeGreaterThanOrEqual(0.88);
			expect(Number(tempo)).toBeLessThanOrEqual(1.16);
		}
		const phases = new Set(Array.from({ length: 40 }, (_, i) => faceClock(`bot-${i}`)["--bot-phase"]));
		expect(phases.size).toBeGreaterThan(36);
	});

	it("loops only on a live face, each on its bot's phase and tempo", () => {
		const loops = [...css.matchAll(/([^{}]+)\{[^{}]*animation:([^;]*infinite[^;]*);/g)];
		expect(loops.map(([, , value]) => value.match(/omp-face-[a-z]+/)?.[0]).sort()).toEqual([
			"omp-face-blink",
			"omp-face-doze",
			"omp-face-float",
			"omp-face-focus",
			"omp-face-glance",
			"omp-face-perk",
			"omp-face-pulse",
			"omp-face-read",
		]);
		for (const [, selector, value] of loops) {
			expect(selector).toMatch(/\[data-face-live(?:="\w+")?\]/);
			expect(value).toContain("var(--bot-tempo, 1)");
			expect(value).toContain("var(--bot-phase, 0s)");
		}
	});

	it("keeps the contact shadow on the same uneven beats as the two breaths", () => {
		const beats = (name: string) =>
			[
				...css
					.split(`@keyframes omp-face-${name} {`)[1]
					.split("\n}")[0]
					.matchAll(/^\s*(\d+)% \{/gm),
			].map(match => Number(match[1]));
		expect(beats("shadow")).toEqual(beats("float"));
		expect(beats("float").length).toBeGreaterThan(4);
		expect(css).toMatch(
			/\[data-face-live\] \.omp-face-breath,\s*\[data-face-live\]::before\s*\{\s*animation: omp-face-float/,
		);
	});

	it("rests every loop and the hover under reduced motion", () => {
		const block = css.match(/@media \(prefers-reduced-motion: reduce\)\s*\{([\s\S]*?)\n\}/)?.[1] ?? "";
		expect(block).toContain("[data-bot-face] *");
		expect(block).toContain("animation: none !important");
		expect(block).toContain("transition: none !important");
	});

	it("wraps the rig's contours in the groups the CSS moves, never the rig's own", async () => {
		const page = await mount(<BotFace seed="bot-1" />);
		const eyes = page.querySelector(".omp-face-hop .omp-face-gaze .omp-face-eyes");
		expect(eyes?.querySelector('[data-face-part="left"]')).not.toBeNull();
		expect(page.querySelector('.omp-face-hop .omp-face-head [data-face-part="character"]')).not.toBeNull();
		for (const group of page.querySelectorAll(".omp-face-hop, .omp-face-gaze, .omp-face-eyes"))
			expect(group.getAttribute("transform")).toBeNull();
	});
});
