/**
 * BotFace — a bot's living face (adapted from momobot's `app/src/components/agents/bot-face.tsx` and
 * `abstract-avatar.tsx`, MIT; LICENSES/MIT-momobot.txt): a small character whose default colour, shape and eyes come from
 * `seed`, the bot's id, so the same bot has the same face on every device. React draws it at rest and owns its identity;
 * the rig (`lib/bot-face-motion.ts`) is loaded once the page has loaded and moves the same contours in place, without
 * re-rendering: it acts out `presence`, glances at a pointer passing close and gives a little when pressed.
 *
 * A matte clay object (the owner's ask, 13 Dec 2026): no gloss, no cheeks, no mouth. One soft top-left light, a shaded
 * edge, a bounce from the ground and a coloured contact shadow shape the body; the two eyes are pressed into it. A
 * state reads from the eyes alone (lowered while working, wide when it needs you, a wince on failure, smiling arcs on
 * a good finish) and from a quiet tone on the rim and behind it.
 *
 * The shell, eyes and aura sit at different depths. The rig turns their shared parent and keeps all layers on the
 * same spring. Lighting stays clipped to the bot's deforming outline.
 *
 * Once the rig is live (`data-face-live`) the face is never a still picture and never a loop (the owner's ask, 13 Dec
 * 2026: no fixed keyframes, no fixed places to look): its own life (`lib/bot-face-life.ts`) picks where it looks, when
 * it blinks and how it breathes from its bot's temperament and a stream of decisions of its own, so no two faces, and
 * no two copies of one face, move alike. The eyes jump first; the head, its light and its contact shadow follow on a
 * softer spring. The stylesheet (`styles/bot-face.css`) holds no animation: it draws the clay and the paused bot's
 * closed eyes, which are its state, not motion.
 *
 * Still under reduced motion (its state's eyes, no movement), and at rest in test runs (the `botFaces` pref is `"rest"`: main sets it under
 * MOMO_HEADLESS unless MOMO_TEST_BOT_FACES=1, the dev harness unless `?faces=1`), so captures stay the same. Off
 * screen or in a hidden window it keeps no timer and asks for no frame; settled between glances, or in an unfocused
 * window, it breathes on a ten-a-second step and asks for no frame either (`lib/bot-face-rig.ts`). Decorative: whoever
 * draws it names the bot.
 */
import { type CSSProperties, useEffect, useId, useMemo, useRef } from "react";
import { AVATAR_SHAPES, type AvatarShape } from "../../../shared/bot-avatar";
import { FACE_VIEWBOX, type FacePresence, faceDrawing, faceTraits, REST_FACE_POSE } from "../../lib/bot-face";
import type { FaceMood } from "../../lib/bot-face-life";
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
	/** Paints the body in this colour instead of the seed's. */
	color?: string;
	/** Absent on older bots, which retain their seeded outline. */
	shape?: AvatarShape;
	/** Its bot is paused: the eyes close (and open a little while hovered). */
	asleep?: boolean;
	className?: string;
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

export function BotFace({ seed, size = 32, presence = "idle", asleep = false, color, shape, className }: BotFaceProps) {
	const id = useId();
	const viewBox = `${-FACE_VIEWBOX / 2} ${-FACE_VIEWBOX / 2} ${FACE_VIEWBOX} ${FACE_VIEWBOX}`;
	const node = useRef<HTMLSpanElement>(null);
	const motion = useRef<FaceMotion.BotFaceMotion | null>(null);
	const latest = useRef({ presence, asleep });
	latest.current = { presence, asleep };
	const traits = useMemo(
		() => faceTraits(seed, shape && AVATAR_SHAPES.includes(shape) ? shape : undefined),
		[seed, shape],
	);
	const drawing = useMemo(() => faceDrawing(traits, REST_FACE_POSE), [traits]);
	const sculpted = traits.shape && traits.shape !== "orb";
	const mood: FaceMood = asleep ? "asleep" : presence;

	useEffect(() => {
		let gone = false;
		const face = node.current;
		void loadRig().then(rig => {
			if (gone || !rig || !face) return;
			motion.current = rig.attachBotFace(face, seed, latest.current.presence, {
				asleep: latest.current.asleep,
				traits,
			});
		});
		return () => {
			gone = true;
			motion.current?.dispose();
			motion.current = null;
		};
	}, [seed, traits]);
	useEffect(() => motion.current?.update(presence, asleep), [presence, asleep]);

	return (
		<span
			aria-hidden
			className={cx("inline-flex shrink-0", className)}
			data-bot-face={seed}
			data-face-mood={mood}
			data-face-shape={traits.shape ?? "orb"}
			ref={node}
			style={{ width: size, height: size, "--bot-body": color ?? traits.bodyColor } as CSSProperties}
		>
			<span className="omp-face-ground" />
			<span className="omp-face-hop">
				<span className="omp-face-breath">
					<span className="omp-face-head" style={{ transform: drawing.transform }}>
						<span className="omp-face-aura" />
						<svg viewBox={viewBox}>
							<defs>
								<path d={drawing.body} id={`${id}-body`} data-face-part="clip" />
								<clipPath id={id}>
									<use href={`#${id}-body`} />
								</clipPath>
								{/* Matte clay: one soft top-left light, a terminator, a bounce from the ground, an occluded edge. */}
								<radialGradient
									cx="50%"
									cy="50%"
									data-face-part="light"
									fx={drawing.light.x}
									fy={drawing.light.y}
									id={`${id}-shell`}
									r="64%"
								>
									<stop className="omp-face-tint" stopOpacity=".36" />
									<stop className="omp-face-tint" offset=".3" stopOpacity=".2" />
									<stop className="omp-face-tint" offset=".5" stopOpacity="0" />
									<stop className="omp-face-shade" offset=".5" stopOpacity="0" />
									<stop className="omp-face-shade" offset=".8" stopOpacity=".26" />
									<stop className="omp-face-shade" offset="1" stopOpacity=".5" />
								</radialGradient>
								<radialGradient id={`${id}-bounce`} cx="56%" cy="108%" r="38%">
									<stop className="omp-face-tint" stopOpacity=".28" />
									<stop className="omp-face-tint" offset="1" stopOpacity="0" />
								</radialGradient>
								<radialGradient id={`${id}-rim`} r="52%">
									<stop className="omp-face-rim" offset=".8" stopOpacity="0" />
									<stop className="omp-face-rim omp-face-rim-edge" offset="1" />
								</radialGradient>
								{sculpted && (
									<linearGradient id={`${id}-edge`} x2="55%" y2="100%">
										<stop className="omp-face-tint" stopOpacity=".48" />
										<stop className="omp-face-shade" offset=".5" stopOpacity=".3" />
										<stop className="omp-face-shade" offset="1" stopOpacity=".62" />
									</linearGradient>
								)}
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
								{/* Grade the light along the actual perimeter, including the ears and the folds between petals. */}
								{sculpted && (
									<g
										className="omp-face-edge"
										clipPath={`url(#${id})`}
										fill="none"
										stroke={`url(#${id}-edge)`}
										strokeLinejoin="round"
									>
										<use href={`#${id}-body`} strokeWidth="6" strokeOpacity=".12" />
										<use href={`#${id}-body`} strokeWidth="3.5" strokeOpacity=".19" />
										<use href={`#${id}-body`} strokeWidth="1.6" strokeOpacity=".27" />
									</g>
								)}
							</g>
						</svg>
						<span className="omp-face-gaze">
							<span className="omp-face-eyes">
								<svg viewBox={viewBox}>
									<defs>
										<clipPath id={`${id}-eyes`}>
											<use href={`#${id}-left`} />
											<use href={`#${id}-right`} />
										</clipPath>
									</defs>
									{/* Pressed into the clay: a lit lower lip, a shaded well, the cream eye set a little into it. */}
									<g clipPath={`url(#${id})`}>
										<g className="omp-face-eye-lip">
											<use href={`#${id}-left`} />
											<use href={`#${id}-right`} />
										</g>
										<g className="omp-face-eye-well">
											<path
												d={drawing.left.path}
												data-face-part="left"
												id={`${id}-left`}
												transform={drawing.left.transform}
											/>
											<path
												d={drawing.right.path}
												data-face-part="right"
												id={`${id}-right`}
												transform={drawing.right.transform}
											/>
										</g>
										<g clipPath={`url(#${id}-eyes)`}>
											<g className="omp-face-eye-fill">
												<use href={`#${id}-left`} />
												<use href={`#${id}-right`} />
											</g>
										</g>
									</g>
								</svg>
							</span>
						</span>
					</span>
				</span>
			</span>
		</span>
	);
}
