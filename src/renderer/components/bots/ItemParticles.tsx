/**
 * The background of an item at work in the bot Home's list (`BotInspectorHome.tsx` `WorkingItemRow`): particles whose
 * pace and glow follow the worker's live tok/s and whose number and depth follow the tokens used so far
 * (`item-particles.ts` maps the two figures; `styles/item-particles.css` draws them). With no rate it only breathes.
 * Purely a picture: hidden from assistive tech, under the row's text, taking no pointer.
 *
 * The drift is a CSS loop per depth, so the compositor moves it. A new rate changes the loop's period, which alone
 * would jump every dot to another place of the loop; `retime` shifts the loop's delay by as much, so the dots keep
 * their place and only their pace changes. It rests while the window is hidden, stands still under reduced motion and
 * is held to ten frames a second by `lib/cue-clock.ts` like every loop.
 */
import { type CSSProperties, memo, useLayoutEffect, useMemo, useRef } from "react";
import { useWindowVisible } from "../common/LiveShimmer";
import { type ItemParticle, itemParticleField, itemParticles, type ParticleDepth } from "./item-particles";
import "../../styles/item-particles.css";

const DRIFT = "omp-item-particles-drift";

/** Give `layer`'s drift the period `periodMs`, from where it is now. */
function retime(layer: HTMLElement, periodMs: number): void {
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

const Layer = memo(function Layer({ depth, particles }: { depth: ParticleDepth; particles: readonly ItemParticle[] }) {
	return (
		<span className="omp-item-particles-layer" data-particle-depth={depth}>
			{/* Each dot twice, half the layer apart: the loop's end is its start. */}
			{[0, 50].map(offset =>
				particles.map(particle => (
					<i
						className="omp-item-particle"
						data-item-particle={offset === 0 ? "" : undefined}
						key={`${offset}-${particle.x}`}
						style={{ left: `${particle.x * 50 + offset}%`, top: `${particle.y * 100}%`, opacity: particle.alpha }}
					/>
				)),
			)}
		</span>
	);
});

export function ItemParticles({
	seed,
	tokensPerSecond,
	tokens,
}: {
	/** What keeps one item's field the same on every render: its id. */
	seed: string;
	/** The worker's live output rate; none (or stale) is no output. */
	tokensPerSecond: number | undefined;
	/** The tokens the item has used so far. */
	tokens: number | undefined;
}) {
	const visible = useWindowVisible();
	const field = itemParticleField(tokensPerSecond, tokens);
	const root = useRef<HTMLSpanElement>(null);
	const layers = useMemo(() => {
		const particles = itemParticles(seed, field.count);
		return ([0, 1, 2] as const)
			.map(depth => ({ depth, particles: particles.filter(particle => particle.depth === depth) }))
			.filter(layer => layer.particles.length > 0);
	}, [seed, field.count]);
	// A layer that just arrived (the total grew past a depth) takes the period too.
	// biome-ignore lint/correctness/useExhaustiveDependencies: the layer count is what brings a new layer to retime
	useLayoutEffect(() => {
		for (const layer of root.current?.querySelectorAll<HTMLElement>(".omp-item-particles-layer") ?? [])
			retime(layer, field.periodMs);
	}, [field.periodMs, layers.length]);
	return (
		<span
			aria-hidden
			className="omp-item-particles"
			data-item-particles={field.flow}
			data-particles-layers={field.layers}
			data-particles-period={field.periodMs}
			data-paused={visible ? undefined : ""}
			ref={root}
			style={{ "--particle-glow": field.glow, "--particle-opacity": field.opacity } as CSSProperties}
		>
			<span className="omp-item-particles-field">
				<span className="omp-item-particles-wash" />
				{layers.map(layer => (
					<Layer depth={layer.depth} key={layer.depth} particles={layer.particles} />
				))}
			</span>
		</span>
	);
}
