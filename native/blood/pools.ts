import { accountModelRefKey } from "../../src/shared/orchestration";
import type { Compare } from "./verify";

export function verifyPools(compare: Compare) {
	const saved = ["", "one", "a:b", "기기"].flatMap(accountId =>
		["", "nova", "nova/2", "모델", "x:y"].flatMap(modelId =>
			[undefined, null, "", "vendor", "지역/경로", " "].flatMap(subProvider =>
				[undefined, "low", "high"].map(effort => ({ accountId, modelId, subProvider, effort })),
			),
		),
	);
	compare("pool_ref", saved, accountModelRefKey);
}
