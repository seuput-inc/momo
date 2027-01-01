import {
	autoDeviceColor,
	DEVICE_COLORS,
	deviceColorOf,
	isDeviceColorChoice,
} from "../../src/renderer/lib/device-color";
import type { Compare } from "./verify";

export function verifyHostColors(compare: Compare) {
	const choices = [...DEVICE_COLORS, "none"] as const;
	const labels = [
		"",
		"automatic",
		"red",
		"한",
		"🚀",
		...choices.flatMap(color => [color, color.toUpperCase(), " " + color, color + " ", color + "\n", color + "!"]),
	];
	compare("device_choice", labels, isDeviceColorChoice);
	const hosts = [
		"",
		"a",
		"A",
		"한글",
		"🚀",
		"e\u0301",
		"é",
		"abcdefghi",
		"0",
		"__proto__",
		...Array.from({ length: 256 }, (_, i) => "device-" + i + String.fromCodePoint(0x1f300 + i)),
	];
	const samples = [
		...hosts,
		...Array.from({ length: 11172 }, (_, i) => "host-" + String.fromCodePoint(0xac00 + i)),
		...Array.from({ length: 200 }, (_, i) => "x".repeat(i + 1)),
	];
	compare("device_auto", samples, autoDeviceColor);
	const headers = hosts.flatMap(id =>
		[undefined, ...choices].flatMap(choice => [false, true].map(local => ({ id, choice, local }))),
	);
	compare("device_header", headers, ({ id, choice, local }) => deviceColorOf(id, choice, local));
}
