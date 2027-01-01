import { chooseAppearance } from "../../src/renderer/components/bots/bot-appearance";
import { faceTraits, hashSeed, legacyHueIndex, seededStream } from "../../src/renderer/lib/bot-face";
import { AVATAR_KEYS, AVATAR_SHAPES, LEGACY_COLORS } from "../../src/shared/bot-avatar";
import type { Compare } from "./verify";

export function verifyAvatars(compare: Compare) {
	const seeds = [
		"",
		"a",
		"bot",
		"bot-1",
		"🐈",
		"한🚀",
		"\0",
		"é",
		"e\u0301",
		"🐈".repeat(128),
		...Array.from({ length: 256 }, (_, i) => "bot-" + i + "-" + String.fromCodePoint(0x1f300 + i)),
	];
	compare("avatar_seed", seeds, hashSeed);

	// Recover every unsigned word exactly, before any floating point formatting.
	const streams = seeds.flatMap(id => [0, 1, 9, 14, 32].map(count => ({ id, count })));
	compare("avatar_stream", streams, ({ id, count }) => {
		const sample = seededStream(id);
		return Array.from({ length: count }, () => sample() * 2 ** 32);
	});

	const legacy = [...seeds, ...Array.from({ length: 4096 }, (_, i) => "agent-" + i)];
	compare("avatar_hue", legacy, legacyHueIndex);

	const faces = seeds.flatMap(id => [...AVATAR_SHAPES, null].map(shape => ({ id, shape })));
	compare("avatar_traits", faces, ({ id, shape }) => {
		const traits = faceTraits(id, shape ?? undefined);
		return { ...traits, shape: traits.shape ?? null };
	});

	const pairs = AVATAR_SHAPES.flatMap(avatarShape => AVATAR_KEYS.map(avatarColor => ({ avatarShape, avatarColor })));
	const roster = pairs.map((pair, i) => ({ ...pair, id: String(i), name: "Test" }));
	const old = seeds.slice(2, 10).map(id => ({ id, name: "Old" }));
	const rosters: Parameters<typeof chooseAppearance>[0][] = [
		[],
		old,
		old.slice(0, 1),
		[...old, ...roster.slice(0, 4)],
		[
			{ ...old[0], avatarShape: "cat" },
			{ ...old[1], avatarColor: "rose" },
		],
		roster.slice(0, 8),
		roster.slice(0, 41),
		roster.filter((_, i) => i % 3 === 1 || i % 7 === 0),
		roster.slice(1),
		roster,
		[...roster, ...roster.slice(0, 12)],
	];
	const palette = { shapes: AVATAR_SHAPES, colors: AVATAR_KEYS, legacy: LEGACY_COLORS };
	const choices = rosters.flatMap(bots =>
		[null, pairs[0], pairs[pairs.length - 1], chooseAppearance(bots, undefined, 0)].flatMap(exclude =>
			[0, 0.125, 1 / 3, 0.5, 0.875, 1 - Number.EPSILON].map(random => ({ bots, exclude, random, ...palette })),
		),
	);
	// Sample the interior of every tied slot on both sides of palette exhaustion.
	for (const bots of [[], roster]) {
		for (const i of pairs.keys()) choices.push({ bots, exclude: null, random: (i + 0.5) / pairs.length, ...palette });
	}
	compare("avatar_choice", choices, ({ bots, exclude, random }) =>
		chooseAppearance(bots, exclude ?? undefined, random),
	);
}
