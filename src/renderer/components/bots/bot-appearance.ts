import { AVATAR_KEYS, AVATAR_SHAPES, type BotAppearance, LEGACY_COLORS } from "../../../shared/bot-avatar";
import type { Bot } from "../../../shared/bots";
import { legacyHueIndex } from "../../lib/bot-face";

type Profile = Pick<Bot, "id" | "name" | "avatarShape" | "avatarColor">;

// The renderer previews the host's choice before an id exists. Include paired hosts in
// this view, and count older seeded colours by hue without changing what those bots wear.
export function chooseAppearance(
	bots: readonly Profile[],
	exclude?: Partial<BotAppearance>,
	random = Math.random(),
): BotAppearance {
	const counts = new Map<string, number>();
	for (const bot of bots) {
		const shape = bot.avatarShape ?? "orb";
		const color = bot.avatarColor ?? LEGACY_COLORS[legacyHueIndex(bot.id ?? bot.name)];
		for (const key of [shape, color, shape + color]) counts.set(key, (counts.get(key) ?? 0) + 1);
	}
	const count = (key: string) => counts.get(key) ?? 0;
	const choices: BotAppearance[] = [];
	let best = Infinity;
	for (const avatarShape of AVATAR_SHAPES) {
		for (const avatarColor of AVATAR_KEYS) {
			if (avatarShape === exclude?.avatarShape && avatarColor === exclude.avatarColor) continue;
			const shapes = count(avatarShape);
			const colors = count(avatarColor);
			// Minimise pair usage first, then how many axes are taken, then their combined usage.
			const taken = Number(shapes > 0) + Number(colors > 0);
			const score = (count(avatarShape + avatarColor) * 3 + taken) * (2 * bots.length + 1) + shapes + colors;
			if (score > best) continue;
			if (score < best) {
				choices.length = 0;
				best = score;
			}
			choices.push({ avatarShape, avatarColor });
		}
	}
	return choices[Math.floor(random * choices.length)];
}
