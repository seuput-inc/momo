import { DEVICE_COLORS, isDeviceColorChoice } from "../../src/renderer/lib/device-color";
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
}
