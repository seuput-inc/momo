/**
 * A field of particles behind something that works: a faint wash and up to three depths of dots drifting along the
 * box, whose pace, glow, brightness and number its user maps from real figures (`particle-field.ts` holds the shape
 * and the scales; `styles/particle-field.css` draws it). Users: a bot's item at work (`bots/ItemParticles.tsx`, from
 * the row's tok/s and token total) and the composer while its session works (`layout/composer/ComposerLive.tsx`, from
 * the session's workload). Purely a picture: hidden from assistive tech, under the box's content, taking no pointer.
 *
 * The drift is a CSS loop per depth, so the compositor moves it. A new pace changes the loop's period, which alone
 * would jump every dot to another place of the loop; `retime` shifts the loop's delay by as much, so the dots keep
 * their place and only their pace changes. It rests while the window is hidden, stands still under reduced motion and
 * is held to ten frames a second by `lib/cue-clock.ts` like every loop.
 */
import { type CSSProperties, memo, useLayoutEffect, useMemo, useRef } from "react";
import { useNearViewport } from "../../hooks/use-near-viewport";
import { cx } from "../../lib/format";
import { useWindowVisible } from "./LiveShimmer";
import { fieldParticles, type Particle, type ParticleDepth, type ParticleFieldShape } from "./particle-field";
import "../../styles/particle-field.css";

const DRIFT = "omp-particles-drift";

/** Give `layer`'s drift the period `periodMs`, from where it is now. */
function retime(layer: HTMLElement, periodMs: number): void {
	// The first period has no phase to preserve. Asking for animations here would
	// flush styles after the previous layer's write for every newly mounted item.
	if (!layer.style.getPropertyValue("--particle-period")) {
		layer.style.setProperty("--particle-period", `${periodMs}ms`);
		return;
	}
	const drift =
		typeof layer.getAnimations === "function"
			? layer.getAnimations().find(animation => (animation as CSSAnimation).animationName === DRIFT)
			: undefined;
	const timing = drift?.effect?.getComputedTiming();
	const progress = timing?.progress;
	const at = Number(drift?.currentTime);
	// The stylesheet stretches a deeper layer's period (`--particle-depth-tempo`); the loop's own length says by how much.
	const stretch = Number(timing?.duration) / Number.parseFloat(layer.style.getPropertyValue("--particle-period"));
	layer.style.setProperty("--particle-period", `${periodMs}ms`);
	if (progress == null || !Number.isFinite(at) || !Number.isFinite(stretch) || stretch <= 0) return;
	const length = periodMs * stretch;
	const lead = (((progress * length - at) % length) + length) % length;
	layer.style.setProperty("--particle-shift", `${-lead.toFixed(1)}ms`);
}

interface Dot extends Particle {
	/** Beyond the field's count: kept in place and faded out, to fade back in when the count grows again. */
	off: boolean;
}

const Layer = memo(function Layer({ depth, dots }: { depth: ParticleDepth; dots: readonly Dot[] }) {
	return (
		<span className="omp-particles-layer" data-particle-depth={depth}>
			{/* Each dot twice, half the layer apart: the loop's end is its start. */}
			{[0, 50].map(offset =>
				dots.map(dot => (
					<i
						className="omp-particle"
						data-particle={offset === 0 && !dot.off ? "" : undefined}
						data-particle-off={dot.off ? "" : undefined}
						key={`${offset}-${dot.x}`}
						style={
							{
								left: `${dot.x * 50 + offset}%`,
								top: `${dot.y * 100}%`,
								"--particle-alpha": dot.alpha,
							} as CSSProperties
						}
					/>
				)),
			)}
		</span>
	);
});

export function ParticleField({
	seed,
	field,
	capacity,
	className,
}: {
	/** What keeps one field the same on every render: its owner's id. */
	seed: string;
	field: ParticleFieldShape;
	/**
	 * The most dots the field will ever hold. With it every dot up to the capacity stays mounted and the ones beyond
	 * `field.count` are faded out, so a count that rises and falls fades dots in and out instead of popping them.
	 * Without it only `field.count` dots exist.
	 */
	capacity?: number;
	className?: string;
}) {
	const visible = useWindowVisible();
	const root = useRef<HTMLSpanElement>(null);
	const onScreen = useNearViewport(root, { continuous: true, margin: "0px" });
	const held = Math.max(field.count, capacity ?? 0);
	const layers = useMemo(() => {
		const dots = fieldParticles(seed, held).map((particle, index) => ({ ...particle, off: index >= field.count }));
		return ([0, 1, 2] as const)
			.map(depth => ({ depth, dots: dots.filter(dot => dot.depth === depth) }))
			.filter(layer => layer.dots.length > 0);
	}, [seed, held, field.count]);
	// A layer that just arrived (the count grew past a depth) takes the period too.
	// biome-ignore lint/correctness/useExhaustiveDependencies: the layer count is what brings a new layer to retime
	useLayoutEffect(() => {
		for (const layer of root.current?.querySelectorAll<HTMLElement>(".omp-particles-layer") ?? [])
			retime(layer, field.periodMs);
	}, [field.periodMs, layers.length]);
	return (
		<span
			aria-hidden
			className={cx("omp-particles", className)}
			data-particles={field.flow}
			data-particles-layers={field.layers}
			data-particles-period={field.periodMs}
			data-paused={visible && onScreen ? undefined : ""}
			ref={root}
			style={{ "--particle-glow": field.glow, "--particle-opacity": field.opacity } as CSSProperties}
		>
			<span className="omp-particles-field">
				<span className="omp-particles-wash" />
				{layers.map(layer => (
					<Layer depth={layer.depth} dots={layer.dots} key={layer.depth} />
				))}
			</span>
		</span>
	);
}
