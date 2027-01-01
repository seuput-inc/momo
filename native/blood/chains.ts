import { selectorKind } from "../../src/renderer/components/settings/fallback-chains";
import type { Compare } from "./verify";

export function verifyChains(compare: Compare) {
	const tokens = ["", "default", "DEFAULT", "role", "*", "a*", "모델🚀", " ", "p:q", "a/b", "/", "id:high"];
	const selectors = [
		...tokens,
		...tokens.flatMap(a => tokens.flatMap(b => [a + "/" + b, a + "/" + b + "/*", a + "/" + b + "/id"])),
	];
	compare("chain_selector", selectors, key => {
		const s = selectorKind(key);
		return {
			kind: s.kind,
			provider: "provider" in s ? s.provider : null,
			id: "id" in s ? s.id : null,
			role: "role" in s ? s.role : null,
		};
	});
}
