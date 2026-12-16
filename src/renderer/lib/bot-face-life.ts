/**
 * A bot's own life: what its face does while nothing asks anything of it. No timeline and no list of places to look:
 * a seeded behaviour machine in continuous space, stepped by the rig's frame (`bot-face-rig.ts`).
 *
 * - **Gaze**: a fixation at a point on the (yaw, pitch) plane, then a jump to the next. Each jump samples an intent
 *   from its mood's weights (straight at the person, anywhere around, a small step from here, reading along a line,
 *   up to its own side, averted) and then a point, a dwell and a small expression from continuous distributions.
 * - **Head**: asked to follow a part of a glance a moment after the eyes left; the rig's soft spring does the rest.
 * - **Blinks**: single, double and slow ones at uneven intervals, and often with a large jump of the eyes.
 * - **Breath and drift**: sums of sines whose ratios are the bot's own and never line up, so no period repeats.
 *
 * `faceCharacter` is the temperament a bot keeps everywhere, from its id; the stream of decisions is seeded by the id
 * and the instance, so the same bot drawn twice is one character doing two different things. `TEMPER` is how each
 * state changes the behaviour. Every decision is taken on the engine's own clock, so a run does not depend on the
 * display's refresh rate.
 */
import { clamp, type FacePresence, seededStream } from "./bot-face";

/** What a face lives out: its bot's state, or sleep for a paused bot. */
export type FaceMood = FacePresence | "asleep";

/** How one bot's movement differs from the next one's, from the same id that draws it. */
export type FaceCharacter = {
	/** Stretches every reaction: above 1 is a slower bot. */
	tempo: number;
	lookDelayMs: number;
	/** How long it takes to react to a new state. */
	latencyMs: number;
	/** Stretches how long it looks at one thing. */
	patience: number;
	curiosity: number;
	/** How far its glances travel. */
	reach: number;
	/** How much of a glance its head takes. */
	headShare: number;
	/** Which side it keeps its own thoughts on. */
	side: 1 | -1;
	/** Stretches the time between blinks. */
	blink: number;
	/** Scales its breathing rate. */
	breath: number;
	/** The two slower and faster waves under each breath, as ratios of its rate. */
	breathMix: [number, number];
	/** How often it shifts its weight, in Hz. */
	sway: number;
	/** Seconds its right lid trails (or leads) the left. */
	lidLag: number;
};

export function faceCharacter(seed: string): FaceCharacter {
	const random = seededStream(`${seed}:character`);
	const span = (min: number, max: number) => min + (max - min) * random();
	return {
		// Wide enough to tell two faces apart, not so wide that one looks agitated.
		tempo: span(0.82, 1.26),
		lookDelayMs: span(35, 100),
		latencyMs: span(20, 140),
		patience: span(0.7, 1.45),
		curiosity: span(0.8, 1.25),
		reach: span(0.78, 1.12),
		headShare: span(0.5, 0.88),
		side: random() < 0.5 ? -1 : 1,
		blink: span(0.72, 1.4),
		breath: span(0.8, 1.25),
		breathMix: [span(0.27, 0.43), span(1.57, 1.93)],
		sway: span(0.045, 0.085),
		lidLag: span(-0.014, 0.014),
	};
}

type Intent = "front" | "explore" | "scan" | "read" | "ponder" | "avert";
type BlinkKind = "single" | "double" | "slow";

type Temper = {
	/** Typical seconds at one fixation. */
	dwell: number;
	/** How far glances go, in look units (1 is close to the rim). */
	reach: number;
	/** Typical seconds between blinks; 0 never blinks. */
	blinkEvery: number;
	breathHz: number;
	breathDepth: number;
	/** How much the eyes wander around a fixation, in percent of the face. */
	drift: number;
	intents: Partial<Record<Intent, number>>;
	blinks: Record<BlinkKind, number>;
};

/** How each state changes the behaviour: what it looks at, for how long, how it blinks and breathes. */
const TEMPER: Record<FaceMood, Temper> = {
	idle: {
		dwell: 1.9,
		reach: 1.1,
		blinkEvery: 4.2,
		breathHz: 0.23,
		breathDepth: 1,
		drift: 0.9,
		intents: { front: 0.32, explore: 0.4, scan: 0.28 },
		blinks: { single: 0.68, double: 0.2, slow: 0.12 },
	},
	// Working: reads line after line, thinks up to its own side now and then, blinks less.
	thinking: {
		dwell: 1.1,
		reach: 0.85,
		blinkEvery: 6.4,
		breathHz: 0.3,
		breathDepth: 0.7,
		drift: 0.5,
		intents: { read: 0.5, ponder: 0.24, scan: 0.18, front: 0.08 },
		blinks: { single: 0.8, double: 0.1, slow: 0.1 },
	},
	// Needs the person: mostly straight at them, with short looks away.
	waiting: {
		dwell: 2.5,
		reach: 0.55,
		blinkEvery: 3.2,
		breathHz: 0.2,
		breathDepth: 1.1,
		drift: 0.7,
		intents: { front: 0.68, scan: 0.2, explore: 0.12 },
		blinks: { single: 0.6, double: 0.32, slow: 0.08 },
	},
	troubled: {
		dwell: 1.6,
		reach: 0.7,
		blinkEvery: 2.6,
		breathHz: 0.34,
		breathDepth: 0.8,
		drift: 1.1,
		intents: { avert: 0.5, front: 0.24, scan: 0.26 },
		blinks: { single: 0.62, double: 0.3, slow: 0.08 },
	},
	happy: {
		dwell: 1.2,
		reach: 0.6,
		blinkEvery: 5,
		breathHz: 0.3,
		breathDepth: 1.2,
		drift: 0.8,
		intents: { front: 0.6, explore: 0.4 },
		blinks: { single: 0.8, double: 0.2, slow: 0 },
	},
	asleep: {
		dwell: 1,
		reach: 0,
		blinkEvery: 0,
		breathHz: 0.13,
		breathDepth: 1.5,
		drift: 0,
		intents: {},
		blinks: { single: 1, double: 0, slow: 0 },
	},
};

/** The same intent twice in a row is this much less likely, so a face does not keep doing one thing. */
const REPEAT = 0.4;
/** Glances stay inside the face. */
const GAZE_LIMIT = 1.15;
/** A jump of the eyes this large often takes a blink with it. */
const BLINK_WITH_JUMP = 0.75;
const BLINK_ON_JUMP = 0.38;
const TURN = Math.PI * 2;

/** What the face is doing right now; the rig reads it after each `step`. */
export type LifeFrame = {
	/** Where the eyes aim, in look units: x to the right, y down. */
	eyeX: number;
	eyeY: number;
	/** Where the head is asked to turn. */
	headX: number;
	headY: number;
	/** A tilt of the head, in degrees. */
	roll: number;
	/** Added to both lids' openness; `skew` opens one eye more than the other. */
	open: number;
	skew: number;
	/** How far each lid is closed by a blink, 0 to 1. */
	blinkLeft: number;
	blinkRight: number;
	/** The chest, about -1 (out) to 1 (in). */
	breath: number;
	/** A slow shift of weight, -1 to 1. */
	sway: number;
	/** The eyes' wander around their fixation, in percent of the face. */
	driftX: number;
	driftY: number;
};

type Pulse = { at: number; close: number; hold: number; open: number };
type Line = { start: number; end: number; x: number; y: number; left: number };

export class FaceLife {
	readonly frame: LifeFrame = {
		eyeX: 0,
		eyeY: 0,
		headX: 0,
		headY: 0,
		roll: 0,
		open: 0,
		skew: 0,
		blinkLeft: 0,
		blinkRight: 0,
		breath: 0,
		sway: 0,
		driftX: 0,
		driftY: 0,
	};
	readonly #character: FaceCharacter;
	readonly #random: () => number;
	/** The lids' own stream, so when it blinks never changes where it looks next. */
	readonly #lids: () => number;
	#mood: FaceMood;
	#clock = 0;
	#intent: Intent | null = null;
	#dwell = 0;
	#line: Line | null = null;
	/** The head's turn waiting for its delay. */
	#headIn = 0;
	#headX = 0;
	#headY = 0;
	/** A pointer it follows, and for how long it has. */
	#attention: { x: number; y: number } | null = null;
	#held = 0;
	/** Just released from a pointer: it tends to come back to the person. */
	#homing = false;
	#pulses: Pulse[] = [];
	#blinkIn: number;
	#lastBlink = Number.NEGATIVE_INFINITY;
	#breathHz: number;
	#breathDepth: number;
	/** Running phases: breath, its two companions, two of sway, four of drift. */
	readonly #phase: number[];
	/** The drift's own rates in Hz, slow and unequal. */
	readonly #driftHz: number[];

	/** `character` is the bot's, `seed` this instance's own stream of decisions. */
	constructor(character: FaceCharacter, seed: string, mood: FaceMood) {
		this.#character = character;
		this.#random = seededStream(`${seed}:gaze`);
		this.#lids = seededStream(`${seed}:lids`);
		this.#mood = mood;
		const temper = TEMPER[mood];
		this.#breathHz = temper.breathHz * character.breath;
		this.#breathDepth = temper.breathDepth;
		this.#phase = Array.from({ length: 9 }, () => this.#random() * TURN);
		this.#driftHz = [0.19, 0.47, 0.23, 0.41].map(hz => hz * (0.8 + 0.4 * this.#random()));
		// It was already in the middle of something when first seen.
		if (mood !== "asleep") {
			this.#glance();
			this.#dwell *= this.#random();
			this.#arriveHead();
			this.#pulses = [];
		}
		this.#blinkIn = this.#nextBlink() * this.#lids();
		this.#lastBlink = Number.NEGATIVE_INFINITY;
		this.#breathe(0);
	}

	/** Its bot's state changed: what it was looking at ends soon, and the new temper takes over. */
	setMood(mood: FaceMood): void {
		if (mood === this.#mood) return;
		this.#mood = mood;
		this.#line = null;
		if (mood === "asleep") {
			this.#pulses = [];
			this.#headIn = 0;
			Object.assign(this.frame, { eyeX: 0, eyeY: 0, headX: 0, headY: 0, roll: 0, open: 0, skew: 0 });
			return;
		}
		this.#dwell = Math.min(this.#dwell, 0.12 + 0.3 * this.#random());
		this.#blinkIn = Math.min(this.#blinkIn, this.#nextBlink());
	}

	/** A pointer to follow with the eyes (the head joins if it stays), or null once it has gone. */
	attend(look: { x: number; y: number } | null): void {
		if (look) {
			if (!this.#attention) {
				this.#held = 0;
				this.#line = null;
				this.#headIn = 0;
				this.#saccade(look.x, look.y);
				Object.assign(this.frame, { roll: 0, skew: 0, open: 0.05 });
			}
			this.#attention = look;
			return;
		}
		if (!this.#attention) return;
		this.#attention = null;
		// It keeps looking where the pointer was for a moment, then finds its own way back.
		this.#dwell = 0.25 + 0.5 * this.#random();
		this.#homing = true;
	}

	/**
	 * Seconds until it next decides something its eyes show (a glance, the head's turn, a blink): 0 while a blink is
	 * under way or about to start, Infinity when nothing is coming (asleep). The rig steps a settled face on a timer
	 * timed to this, so no glance or blink starts late.
	 */
	get due(): number {
		const lag = Math.abs(this.#character.lidLag);
		if (this.#pulses.some(pulse => this.#clock - lag < pulse.at + pulse.close + pulse.hold + pulse.open)) return 0;
		if (this.#mood === "asleep") return Number.POSITIVE_INFINITY;
		let due = TEMPER[this.#mood].blinkEvery > 0 ? Math.max(0, this.#blinkIn) : Number.POSITIVE_INFINITY;
		if (this.#attention) {
			const joins = (0.22 * this.#character.tempo) / this.#character.curiosity;
			if (this.#held <= joins) due = Math.min(due, joins - this.#held);
		} else {
			due = Math.min(due, Math.max(0, this.#dwell));
			if (this.#headIn > 0) due = Math.min(due, this.#headIn);
		}
		return due;
	}

	step(seconds: number): void {
		const dt = clamp(seconds, 0, 0.1);
		this.#clock += dt;
		this.#breathe(dt);
		const frame = this.frame;
		if (this.#mood !== "asleep") {
			if (this.#attention) {
				this.#held += dt;
				frame.eyeX = this.#attention.x;
				frame.eyeY = this.#attention.y;
				// A passing pointer gets the eyes; one that stays gets the head too.
				if (this.#held > (0.22 * this.#character.tempo) / this.#character.curiosity) {
					frame.headX = this.#attention.x * this.#character.headShare;
					frame.headY = this.#attention.y * this.#character.headShare;
				}
			} else {
				this.#dwell -= dt;
				if (this.#dwell <= 0) this.#glance();
				if (this.#headIn > 0) {
					this.#headIn -= dt;
					if (this.#headIn <= 0) this.#arriveHead();
				}
			}
			if (TEMPER[this.#mood].blinkEvery > 0) {
				this.#blinkIn -= dt;
				if (this.#blinkIn <= 0) this.#blink(this.#pick<BlinkKind>(TEMPER[this.#mood].blinks, null, this.#lids));
			}
		}
		frame.blinkLeft = this.#lid(this.#clock);
		frame.blinkRight = this.#lid(this.#clock - this.#character.lidLag);
		if (this.#pulses.length && this.#clock - this.#pulses[0].at > 1.2) this.#pulses.shift();
	}

	#gauss(): number {
		return Math.sqrt(-2 * Math.log(1 - this.#random())) * Math.cos(TURN * this.#random());
	}

	#pick<T extends string>(weights: Partial<Record<T, number>>, last: T | null, random = this.#random): T {
		const entries = Object.entries(weights) as [T, number][];
		const weigh = ([name, weight]: [T, number]) => (name === last ? weight * REPEAT : weight);
		let at = random() * entries.reduce((sum, entry) => sum + weigh(entry), 0);
		for (const entry of entries) {
			at -= weigh(entry);
			if (at < 0) return entry[0];
		}
		return entries[entries.length - 1][0];
	}

	/** Breath, sway and drift: running phases, so a change of rate never jumps. */
	#breathe(dt: number): void {
		const temper = TEMPER[this.#mood];
		const character = this.#character;
		const ease = 1 - Math.exp(-dt / 1.4);
		this.#breathHz += (temper.breathHz * character.breath - this.#breathHz) * ease;
		this.#breathDepth += (temper.breathDepth - this.#breathDepth) * ease;
		const phase = this.#phase;
		const turn = TURN * this.#breathHz * dt;
		phase[0] += turn;
		phase[1] += turn * character.breathMix[0];
		phase[2] += turn * character.breathMix[1];
		phase[3] += TURN * character.sway * dt;
		phase[4] += TURN * character.sway * 0.618 * dt;
		for (let i = 0; i < 4; i++) phase[5 + i] += TURN * this.#driftHz[i] * dt;
		const frame = this.frame;
		// One breath is never the size of the last: a slower wave swells it, a faster one roughens it.
		frame.breath =
			this.#breathDepth * (Math.sin(phase[0]) * (0.74 + 0.26 * Math.sin(phase[1])) + 0.16 * Math.sin(phase[2]));
		frame.sway = 0.62 * Math.sin(phase[3]) + 0.38 * Math.sin(phase[4]);
		frame.driftX = temper.drift * (0.6 * Math.sin(phase[5]) + 0.4 * Math.sin(phase[6]));
		frame.driftY = temper.drift * 0.7 * (0.6 * Math.sin(phase[7]) + 0.4 * Math.sin(phase[8]));
	}

	/** The next fixation: an intent from the mood, then a point, a dwell and an expression of its own. */
	#glance(): void {
		const temper = TEMPER[this.#mood];
		const character = this.#character;
		const u = this.#random;
		const reach = temper.reach * character.reach;
		const from = this.frame;
		const intent: Intent = this.#line
			? "read"
			: this.#homing && u() < 0.7
				? "front"
				: this.#pick(temper.intents, this.#intent);
		this.#homing = false;
		let x = 0;
		let y = 0;
		let dwell = temper.dwell * character.patience * Math.exp(0.5 * this.#gauss());
		let roll = 0;
		let open = 0;
		let skew = 0;
		switch (intent) {
			case "front":
				x = 0.07 * reach * this.#gauss();
				y = 0.05 * reach * this.#gauss();
				dwell *= 1.3;
				// Now and then a questioning tilt at the person.
				if (u() < 0.3 * character.curiosity) {
					roll = (u() < 0.5 ? -1 : 1) * (2.5 + 4.5 * u());
					open = 0.04 + 0.08 * u();
				}
				break;
			case "explore": {
				// Anywhere around, wider than tall, a little more often towards its own side.
				const angle = TURN * u();
				const radius = reach * (0.42 + 0.68 * Math.sqrt(u()));
				x = radius * Math.cos(angle) + 0.14 * character.side;
				y = radius * Math.sin(angle) * 0.72;
				if (u() < 0.36 * character.curiosity) {
					roll = (u() < 0.5 ? -1 : 1) * (2 + 5 * u());
					open = 0.05 + 0.13 * u();
				}
				break;
			}
			case "scan":
				// A small step from where it looks, pulled a little towards the middle.
				x = from.eyeX * 0.75 + 0.3 * reach * this.#gauss();
				y = from.eyeY * 0.75 + 0.2 * reach * this.#gauss();
				dwell *= 0.6;
				break;
			case "ponder":
				// Up to its own side, sometimes the other.
				x = (u() < 0.8 ? character.side : -character.side) * (0.4 + 0.55 * u()) * reach;
				y = -(0.45 + 0.55 * u()) * reach;
				dwell *= 1.6;
				skew = (u() < 0.5 ? -1 : 1) * (0.06 + 0.1 * u());
				break;
			case "avert":
				x = (u() < 0.5 ? -1 : 1) * (0.25 + 0.55 * u()) * reach;
				y = (0.35 + 0.55 * u()) * reach;
				dwell *= 1.2;
				break;
			case "read": {
				let line = this.#line;
				if (!line) {
					const start = -(0.5 + 0.35 * u()) * reach;
					line = {
						start,
						end: (0.45 + 0.35 * u()) * reach,
						x: start,
						y: 0.1 + 0.3 * u(),
						left: 1 + Math.floor(u() * 4),
					};
					this.#line = line;
				} else if (line.x >= line.end) {
					if (--line.left <= 0) {
						// The passage is read: on to something else.
						this.#line = null;
						this.#intent = "read";
						this.#glance();
						return;
					}
					line.x = line.start + 0.06 * this.#gauss();
					line.y += 0.07 + 0.1 * u();
				}
				// A cluster of words on, or one back.
				else line.x += u() < 0.12 ? -(0.08 + 0.1 * u()) : 0.13 + 0.2 * u();
				x = line.x;
				y = line.y + 0.02 * this.#gauss();
				dwell = (0.17 + 0.25 * u()) * character.tempo;
				break;
			}
		}
		this.#intent = intent;
		const length = Math.hypot(x, y);
		if (length > GAZE_LIMIT) {
			x *= GAZE_LIMIT / length;
			y *= GAZE_LIMIT / length;
		}
		const jump = Math.hypot(x - from.eyeX, y - from.eyeY);
		this.#dwell = clamp(dwell, 0.16, 9);
		// Lids go with the eyes: lower when it looks down, wider when it looks up.
		from.open = open - 0.09 * Math.max(0, y) + 0.05 * Math.max(0, -y);
		from.skew = skew;
		from.roll = roll;
		if (intent === "read") {
			// The head keeps to the line, not to each word.
			this.#headIn = 0;
			from.headX = x * 0.22;
			from.headY = y * 0.6;
		} else if (jump > 0.3 || u() < 0.4) {
			// The eyes leave first; the head is asked a moment later, for a part of the way.
			const share = character.headShare * (0.55 + 0.45 * u());
			this.#headIn = (0.05 + 0.13 * u()) * character.tempo;
			this.#headX = x * share;
			this.#headY = y * share;
		}
		// A reader sweeps back to the next line without blinking at each one.
		this.#saccade(x, y, intent === "read" ? 0.1 : BLINK_ON_JUMP);
	}

	#saccade(x: number, y: number, blinkChance = BLINK_ON_JUMP): void {
		const frame = this.frame;
		const jump = Math.hypot(x - frame.eyeX, y - frame.eyeY);
		frame.eyeX = x;
		frame.eyeY = y;
		if (jump > BLINK_WITH_JUMP && this.#clock - this.#lastBlink > 0.9 && this.#lids() < blinkChance)
			this.#blink("single");
	}

	#arriveHead(): void {
		this.#headIn = 0;
		this.frame.headX = this.#headX;
		this.frame.headY = this.#headY;
	}

	/** Seconds to the next blink: never right after one, sometimes long after. */
	#nextBlink(): number {
		const mean = TEMPER[this.#mood].blinkEvery * this.#character.blink;
		return mean * Math.min(3, 0.4 - 0.6 * Math.log(1 - this.#lids()));
	}

	#blink(kind: BlinkKind): void {
		const u = this.#lids;
		const pace = this.#character.tempo;
		const pulse = (at: number): Pulse =>
			kind === "slow"
				? {
						at,
						close: (0.14 + 0.07 * u()) * pace,
						hold: (0.09 + 0.12 * u()) * pace,
						open: (0.26 + 0.15 * u()) * pace,
					}
				: {
						at,
						close: (0.055 + 0.025 * u()) * pace,
						hold: (0.02 + 0.03 * u()) * pace,
						open: (0.11 + 0.05 * u()) * pace,
					};
		const first = pulse(this.#clock);
		this.#pulses.push(first);
		// The second of a double starts before the lids are fully open again.
		if (kind === "double")
			this.#pulses.push(pulse(first.at + first.close + first.hold + first.open * (0.45 + 0.4 * u())));
		this.#lastBlink = this.#clock;
		this.#blinkIn = this.#nextBlink();
	}

	/** How closed a lid is at `at`: down fast, held, up slower. */
	#lid(at: number): number {
		let closed = 0;
		for (const pulse of this.#pulses) {
			const t = at - pulse.at;
			if (t <= 0) continue;
			let value = 0;
			if (t < pulse.close) {
				const s = t / pulse.close;
				value = s * s * (3 - 2 * s);
			} else if (t < pulse.close + pulse.hold) value = 1;
			else if (t < pulse.close + pulse.hold + pulse.open) {
				const s = (t - pulse.close - pulse.hold) / pulse.open;
				value = 1 - s * s * (3 - 2 * s);
			}
			closed = Math.max(closed, value);
		}
		return closed;
	}
}
