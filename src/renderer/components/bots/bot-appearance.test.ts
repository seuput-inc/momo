import { describe, expect, it } from "vitest";
import { AVATAR_KEYS, AVATAR_SHAPES, type BotAppearance, LEGACY_COLORS } from "../../../shared/bot-avatar";
import { legacyHueIndex } from "../../lib/bot-face";
import { chooseAppearance } from "./bot-appearance";

describe("a new bot's appearance", () => {
	it("uses fresh shapes and colours first and exhausts every pair before repeating", () => {
		const roster: (BotAppearance & { id: string; name: string })[] = [];
		for (let round = 0; round < 2; round++) {
			const pairs = new Set<string>();
			for (let i = 0; i < AVATAR_SHAPES.length * AVATAR_KEYS.length; i++) {
				const next = chooseAppearance(roster, undefined, (i * 0.37) % 1);
				if (roster.length < AVATAR_SHAPES.length)
					expect(roster.some(bot => bot.avatarShape === next.avatarShape)).toBe(false);
				if (roster.length < AVATAR_KEYS.length)
					expect(roster.some(bot => bot.avatarColor === next.avatarColor)).toBe(false);
				pairs.add(JSON.stringify(next));
				roster.push({ id: String(roster.length), name: "Test", ...next });
			}
			expect(pairs.size).toBe(48);
		}
	});
	it("counts a paired legacy bot as its old seeded shade and shuffles away from the preview", () => {
		const legacy = { id: "bot-1", name: "First", device: "peer" };
		expect(LEGACY_COLORS[legacyHueIndex(legacy.id)]).toBe("sage");
		expect(LEGACY_COLORS[legacyHueIndex("🐈")]).toBe("apricot");
		const first = chooseAppearance([legacy], undefined, 0);
		for (let i = 0; i < 100; i++) {
			const next = chooseAppearance([legacy], first, i / 100);
			expect(next).not.toEqual(first);
			expect(next.avatarShape).not.toBe("orb");
			expect(next.avatarColor).not.toBe("sage");
		}
	});
});
