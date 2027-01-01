import { openedChildStatus } from "../../src/renderer/components/layout/sidebar/sidebar-family";
import type { Compare } from "./verify";

export function verifyFamilies(compare: Compare) {
	const facts = Array.from({ length: 32 }, (_, bits) => ({
		waiting: !!(bits & 1),
		running: !!(bits & 2),
		finished: !!(bits & 4),
		failed: !!(bits & 8),
		unmerged: !!(bits & 16),
	}));
	compare("family_status", facts, openedChildStatus);
}
