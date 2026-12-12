/**
 * BotFace — a bot's living face (adapted from momobot's `app/src/components/agents/bot-face.tsx` and
 * `abstract-avatar.tsx`, MIT; LICENSES/MIT-momobot.txt): a small character whose body colour, shape and eyes come from
 * `seed`, the bot's id, so the same bot has the same face on every device. React draws it at rest and owns its identity;
 * the rig (`lib/bot-face-motion.ts`) is loaded once the page has loaded and moves the same contours in place, without
 * re-rendering: it acts out `presence`, glances at a pointer passing close and bounces when pressed.
 *
 * The shell, features, reflection and aura sit at different depths. The rig turns their shared parent and keeps all
 * layers on the same spring. Lighting stays clipped to the bot's deforming outline.
 *
 * Between the rig's moves the face is never a still picture: `styles/bot-face.css` gives it a pure-CSS life on wrapper
 * groups the rig never writes (two unequal breaths, a double blink now and then, varied glances, reading while its bot works, a
 * perk while it waits on the person, closed eyes while paused, a hello on hover). Each bot keeps its own clock, so two
 * faces side by side never blink together: `--bot-phase` (a negative `animation-delay`) and `--bot-tempo` come from the
 * seed. That life starts with the rig (`data-face-live`), so it stays off wherever the rig does.
 *
 * Still at rest under reduced motion, and in test runs (the `botFaces` pref is `"rest"`: main sets it under
 * MOMO_HEADLESS unless MOMO_TEST_BOT_FACES=1, the dev harness unless `?faces=1`), so captures stay the same. Off
 * screen or in a hidden window it keeps no timer and asks for no frame. Decorative: whoever draws it names the bot.
 */
import { useEffect, useId, useMemo, useRef } from "react";
import { FACE_VIEWBOX, type FacePresence, faceDrawing, faceTraits, hashSeed, REST_FACE_POSE } from "../../lib/bot-face";
import type * as FaceMotion from "../../lib/bot-face-motion";
import { cx } from "../../lib/format";
import "../../styles/bot-face.css";

/** `"rest"` keeps every face still (test runs, see the header). */
const BOT_FACES_PREF = "botFaces";

export interface BotFaceProps {
	/** The bot's stable id. */
	seed: string;
	/** px, or any CSS length. */
	size?: number | string;
	presence?: FacePresence;
	/** Paints the body in this colour instead of the seed's (a face not drawn for a bot yet); the seed keeps its shape. */
	color?: string;
	/** Its bot is paused: the eyes close (and open a little while hovered). */
	asleep?: boolean;
	className?: string;
}

/** What the CSS acts out: the presence, or sleep for a paused bot. */
export type FaceMood = FacePresence | "asleep";

/**
 * Each bot's own clock for the CSS life, from its seed: where in its loops it starts (`--bot-phase`, a negative delay
 * of up to 12 s) and how fast they run (`--bot-tempo`, 0.88 to 1.16), so a row of faces never blinks in unison.
 */
export function faceClock(seed: string): { "--bot-phase": string; "--bot-tempo": string } {
	const hash = hashSeed(`${seed}:clock`);
	return { "--bot-phase": `-${hash % 12_000}ms`, "--bot-tempo": String((88 + ((hash >>> 16) % 29)) / 100) };
}

let rigLoad: Promise<typeof FaceMotion | null> | null = null;

/** The rig module, once per page, after the page's own load; null when faces stay at rest. */
function loadRig() {
	rigLoad ??= (async () => {
		if (!window.omp?.prefs) return null;
		if (document.readyState !== "complete")
			await new Promise(resolve => window.addEventListener("load", resolve, { once: true }));
		if ((await window.omp.prefs.get(BOT_FACES_PREF).catch(() => undefined)) === "rest") return null;
		return import("../../lib/bot-face-motion");
	})().catch(() => null);
	return rigLoad;
}

export function BotFace({ seed, size = 32, presence = "idle", asleep = false, color, className }: BotFaceProps) {
	const id = useId();
	const viewBox = `${-FACE_VIEWBOX / 2} ${-FACE_VIEWBOX / 2} ${FACE_VIEWBOX} ${FACE_VIEWBOX}`;
	const node = useRef<HTMLSpanElement>(null);
	const motion = useRef<FaceMotion.BotFaceMotion | null>(null);
	const latest = useRef(presence);
	latest.current = presence;
	const traits = useMemo(() => faceTraits(seed), [seed]);
	const drawing = useMemo(() => faceDrawing(traits, REST_FACE_POSE), [traits]);
	const clock = useMemo(() => faceClock(seed), [seed]);
	const mood: FaceMood = asleep ? "asleep" : presence;

	useEffect(() => {
		let gone = false;
		const face = node.current;
		void loadRig().then(rig => {
			if (gone || !rig || !face) return;
			motion.current = rig.attachBotFace(face, seed, latest.current);
		});
		return () => {
			gone = true;
			motion.current?.dispose();
			motion.current = null;
		};
	}, [seed]);
	useEffect(() => motion.current?.update(presence), [presence]);

	return (
		<span
			aria-hidden
			className={cx("inline-flex shrink-0", className)}
			data-bot-face={seed}
			data-face-mood={mood}
			ref={node}
			style={{ width: size, height: size, ...clock }}
		>
			<span className="omp-face-hop">
				<span className="omp-face-breath">
					<span className="omp-face-stage">
						<span className="omp-face-head" style={{ transform: drawing.transform }}>
							<svg viewBox={viewBox}>
								<defs>
									<path d={drawing.body} id={`${id}-body`} data-face-part="clip" />
									<clipPath id={id}>
										<use href={`#${id}-body`} />
									</clipPath>
									<radialGradient id={`${id}-shell`} cx="50%" cy="50%" r="52%" fx="32%" fy="17%">
										<stop stopColor="white" stopOpacity=".43" />
										<stop offset=".28" stopColor="white" stopOpacity="0" />
										<stop offset=".55" stopColor="black" stopOpacity=".16" />
										<stop offset=".85" stopColor="black" stopOpacity=".48" />
										<stop offset=".96" stopColor="black" stopOpacity=".24" />
										<stop offset="1" stopColor="white" stopOpacity=".16" />
									</radialGradient>
									<radialGradient id={`${id}-bounce`} cx="57%" cy="108%" r="38%">
										<stop stopColor="white" stopOpacity=".5" />
										<stop offset="1" stopColor="white" stopOpacity="0" />
									</radialGradient>
									<linearGradient id={`${id}-rim`}>
										<stop stopColor="white" stopOpacity=".46" />
										<stop offset=".08" stopColor="white" stopOpacity="0" />
										<stop offset=".92" stopColor="white" stopOpacity="0" />
										<stop offset="1" stopColor="var(--bot-rim, white)" stopOpacity=".54" />
									</linearGradient>
								</defs>
								<g data-face-part="character">
									<path
										d={drawing.body}
										data-face-part="body"
										fill={traits.bodyColor}
										style={color ? { fill: color } : undefined}
									/>
									{["shell", "bounce", "rim"].map(light => (
										<use key={light} href={`#${id}-body`} fill={`url(#${id}-${light})`} />
									))}
								</g>
							</svg>
							<svg className="omp-face-expression" viewBox={viewBox}>
								<g data-face-part="expression" transform={drawing.expression}>
									<path
										className="omp-face-cheeks"
										d="M-8.7 3.1h1.8 M6.9 3.1h1.8"
										stroke="lightpink"
										opacity=".6"
										strokeWidth="1.6"
										strokeLinecap="round"
									/>
									<path
										className="omp-face-mouth"
										d="M-1.9 4.6 Q0 6.8 1.9 4.6"
										fill="none"
										stroke="white"
										strokeWidth="1.15"
										strokeLinecap="round"
									/>
								</g>
							</svg>
							<span className="omp-face-gaze">
								<span className="omp-face-eyes">
									<svg viewBox={viewBox} fill={`url(#${id}-eye)`}>
										<defs>
											<radialGradient
												id={`${id}-eye`}
												cx="33%"
												cy="24%"
												r="80%"
												gradientTransform="translate(0 .12) scale(1 .5)"
											>
												<stop offset=".21" stopColor="white" />
												<stop offset=".25" stopColor="lightsteelblue" />
												<stop offset=".55" stopColor="aliceblue" />
												<stop offset="1" stopColor="white" />
											</radialGradient>
										</defs>
										<g clipPath={`url(#${id})`}>
											<path d={drawing.left.path} data-face-part="left" transform={drawing.left.transform} />
											<path
												d={drawing.right.path}
												data-face-part="right"
												transform={drawing.right.transform}
											/>
										</g>
									</svg>
								</span>
							</span>
						</span>
					</span>
				</span>
			</span>
		</span>
	);
}
