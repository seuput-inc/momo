/**
 * The background of an item at work in the bot Home's list (`BotInspectorHome.tsx` `WorkingItemRow`): the shared
 * particle field (`common/ParticleField.tsx`) whose pace and glow follow the worker's live tok/s and whose number and
 * depth follow the tokens used so far (`item-particles.ts` maps the two figures). With no rate it only breathes.
 */
import { ParticleField } from "../common";
import { itemParticleField } from "./item-particles";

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
	return <ParticleField field={itemParticleField(tokensPerSecond, tokens)} seed={seed} />;
}
