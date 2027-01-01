import { faceTraits, hashSeed, legacyHueIndex, seededStream } from "../../src/renderer/lib/bot-face";
import { AVATAR_SHAPES } from "../../src/shared/bot-avatar";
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
}
