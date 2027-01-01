import { legacyModelAlias } from "../../src/shared/model-restore";
import type { Compare } from "./verify";

export function verifyRoleModels(compare: Compare) {
	const spaces = ["", " ", "\r\n", "\t", "\u00a0", "\u3000", "\ufeff", "\u200b"];
	const names = [
		"",
		"default",
		"DEFAULT",
		"DeFaUlt",
		"@default",
		"default model",
		"default (auto)",
		"기본값",
		"기본 모델",
		"r/default",
		"r/@default",
		"default-1",
	];
	compare(
		"role_legacy",
		[null, ...spaces.flatMap(left => spaces.flatMap(right => names.map(name => left + name + right)))],
		value => legacyModelAlias(value ?? undefined) ?? null,
	);
}
