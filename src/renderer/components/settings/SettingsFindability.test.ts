/**
 * A first-time user's words reach the row that owns them: the page search ranks
 * the right section's row first for accounts, model roles, updates and resuming
 * interrupted work, in English and Korean.
 */
import { describe, expect, it } from "vitest";
import { translate } from "../../lib/i18n";
import { setWebRuntime, type WebRuntime } from "../../web/runtime";
import { searchSettings } from "./settings-search";

const top = (query: string) =>
	searchSettings({
		query,
		t: key => translate(key),
		entries: [],
		values: {},
		schemaTabLabel: id => id,
		schemaLabel: entry => entry.path,
	}).slice(0, 3);

const CASES: readonly [query: string, target: string][] = [
	["account", "accounts"],
	["accounts", "accounts"],
	["sign in", "accounts"],
	["model roles", "orchestration"],
	["role", "orchestration"],
	["update", "updates"],
	["updates", "updates"],
	["omp update", "updates"],
	["resume", "general"],
	["continue interrupted", "general"],
	["계정", "accounts"],
	["역할", "orchestration"],
	["모델 역할", "orchestration"],
	["업데이트", "updates"],
	["이어서", "general"],
	["중단된 작업", "general"],
];

describe("settings findability", () => {
	it.each(["context summary model", "컨텍스트 요약 모델"])("finds the Direct API summary picker for %s", query => {
		expect(top(query)[0]).toMatchObject({ target: "agent", rowId: "setting-gui-directSummaryModel" });
	});

	it.each(["home repo curator", "홈 레포 사서", "사서 모델"])("finds the curator picker for %s", query => {
		expect(top(query)[0]).toMatchObject({
			target: "orchestration:curator",
			rowId: "settings-orchestration-curator",
		});
	});

	it("finds the desktop pet only where its row exists", () => {
		expect(top("desktopPet")).toContainEqual(expect.objectContaining({ rowId: "setting-gui-desktopPet" }));
		setWebRuntime({} as WebRuntime);
		try {
			expect(top("desktopPet")).toEqual([]);
			expect(top("펫")).toEqual([]);
		} finally {
			setWebRuntime(null as unknown as WebRuntime);
		}
	});
	it.each(CASES)("%s → %s", (query, target) => {
		const results = top(query);
		expect(results.length, query).toBeGreaterThan(0);
		expect(
			results.map(result => result.target.split(":")[0]),
			`${query}: ${results.map(result => `${result.title} (${result.location})`).join(" | ")}`,
		).toContain(target);
	});
});
