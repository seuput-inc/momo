import { normalizeHex } from "../../src/renderer/lib/terminal-import";
import type { Compare } from "./verify";
export function verifyTermfiles(compare: Compare) {
	const digits = "0123456789aBcDeF";
	const colors = Array.from({ length: 4096 }, (_, i) => digits[i >> 8] + digits[(i >> 4) & 15] + digits[i & 15]);
	const samples = [
		"",
		"ab",
		"abcd",
		"12345",
		"1234567",
		"12345678",
		"000000",
		"Aa01F9",
		"a b",
		"가",
		"g12",
		"fff",
		"ab🚀",
	];
	compare(
		"config_hex",
		[...colors, ...samples.flatMap(v => [v, "#" + v, "##" + v, "　#" + v + "\r", " # " + v])],
		normalizeHex,
	);
}
