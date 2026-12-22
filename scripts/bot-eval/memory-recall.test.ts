import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import corpus from "../../native/momo/crates/services/src/memsync/recall-corpus.json";
import {
	codeRuleSelect,
	contentTerms,
	freshCandidates,
	type RecallCandidate,
	recallQuery,
	selectRecall,
} from "../../resources/gui-bridge/modes/memory-recall-core";

const conclusion = (text: string): RecallCandidate => ({ text, title: "", kind: "conclusion", order: 0 });

describe("bilingual memory recall", () => {
	it.each([
		["캐시에서만 무효화했어요", "Cache invalidation"],
		["SESSION recovery", "세션에서도 복구를"],
		["서버조차 재시도는", "Server retries"],
		["deploy rollback", "배포부터 롤백까지"],
		["ＤＢ backups", "데이터베이스의 백업이라도"],
		["세션 복구".normalize("NFD"), "Session recovery"],
	])("matches %s against %s without a judge", async (prompt, text) => {
		const hit = conclusion(text);
		expect(await selectRecall(prompt, [hit, conclusion("오늘 날씨")])).toEqual({ items: [hit], judged: false });
	});

	it.each([
		["retry", "재시도", "retrying", "retried", "retries"],
		["recover", "복구", "recovering", "recovered", "recovers"],
		["invalidate", "무효화", "invalidating", "invalidated", "invalidates"],
		["build", "빌드", "building", "built", "builds"],
		["deploy", "배포", "deploying", "deployed", "deploys"],
		["update", "업데이트", "updating", "updated", "updates"],
	])("retrieves and compares inflections of %s in either language", (base, korean, ...forms) => {
		expect(recallQuery(korean).split(" ")).toEqual(expect.arrayContaining(forms));
		for (const form of forms) {
			expect(recallQuery(form).split(" ")).toEqual(expect.arrayContaining([form, base, `${korean}*`]));
			const hit = conclusion(`server ${form}`);
			expect(codeRuleSelect(`서버 ${korean}`, [hit])).toEqual([hit]);
			expect(codeRuleSelect(`server ${form}`, [conclusion(`서버 ${base}`)])).toHaveLength(1);
			expect(codeRuleSelect(`${form} ${base} ${korean}`, [hit])).toEqual([]);
		}
	});

	it("only adds FTS5 prefix syntax to known Hangul aliases, even with operator-like input", () => {
		const db = new DatabaseSync(":memory:");
		try {
			db.exec("CREATE VIRTUAL TABLE notes USING fts5(body)");
			db.exec("INSERT INTO notes VALUES ('세션에서도'), ('복구를'), ('임의로')");
			const query = recallQuery("＂session＊＂ OR (title:recovering**) AND NOT NEAR(임의*, 4) -^{}+");
			const tokens = query.split(" ");
			expect(tokens.filter(token => token.endsWith("*"))).toEqual(["세션*", "복구*"]);
			for (const token of tokens) expect(token).toMatch(/^(?:[a-z]+|[가-힣]+\*?)$/);
			// ai-memory-store joins bare terms with OR. Exercise the actual FTS5 parser and prefix matching.
			const hits = db.prepare("SELECT body FROM notes WHERE notes MATCH ? ORDER BY rowid").all(tokens.join(" OR "));
			expect(hits).toEqual([{ body: "세션에서도" }, { body: "복구를" }]);
		} finally {
			db.close();
		}
	});

	it("searches for the other language within the server word budget", () => {
		expect(recallQuery("캐시에서만 무효화를").split(" ")).toEqual(
			expect.arrayContaining(["캐시에서만", "캐시", "cache", "invalidation"]),
		);
		expect(recallQuery("session recovery").split(" ")).toEqual(
			expect.arrayContaining(["session", "recovery", "세션*", "복구*"]),
		);
		const expanded = recallQuery("retrying recovering invalidating building deploying updating").split(" ");
		expect(expanded).toHaveLength(24);
		expect(expanded).toEqual(expect.arrayContaining(["retry", "recover", "invalidate", "build", "deploy", "update"]));
		expect(expanded).toEqual(expect.arrayContaining(["재시도*", "복구*", "무효화*", "빌드*", "배포*", "업데이트*"]));
		const long = Array.from({ length: 23 }, (_, n) => `word${n}`);
		expect(recallQuery(["cache", ...long].join(" ")).split(" ")).toEqual(["cache", ...long]);
	});

	it.each([
		["cache 캐시를 caching", "캐시 무효화"],
		["세션 session", "session recovery"],
		["cache에서도", "cache에서는"],
		["서버와 백업", "server timeout"],
		["cache invalidation", "캐시미어 무효화"],
		["캐시 무효화", "캐시미어 invalidation"],
		["cache invalidation", "cachet 무효화"],
		["로그 복구", "로그인 recovery"],
		["session recovery", "sessional 복구"],
		["캐시 무효화", "cachet invalidation"],
		["retrying deployment", "retryable 배포"],
		["로그 복구", "login recovering"],
		["logging in to the server", "서버 재시도 로그"],
		["logged into the server", "서버 재시도 로그"],
		["building server", "buildings 서버"],
		["weather report", "서버 배포"],
		["고마워 다시 해줘", "session recovery"],
	])("rejects unrelated or single-concept matches for %s", (prompt, text) => {
		expect(codeRuleSelect(prompt, [conclusion(text)])).toEqual([]);
	});

	it("keeps the current session and previously recalled conclusions out", () => {
		const current = { ...conclusion("cache invalidation"), sessionId: "current" };
		const old = { ...current, sessionId: "old" };
		const entry = {
			type: "custom_message",
			customType: "momo-memory-recall",
			details: { v: 1, judged: false, items: [{ kind: old.kind, title: "Cache", sessionId: old.sessionId }] },
		};
		expect(codeRuleSelect("캐시 무효화", freshCandidates([current, old], "current", [entry]))).toEqual([]);
	});

	it("uses the existing corpus vocabulary and combines counts for the IDF gate", () => {
		expect(corpus.bodies.map(contentTerms)).toEqual(corpus.terms);
		const hit = conclusion("session recovery");
		const stats = { n: 100, df: { session: 40, recovery: 1 } };
		expect(codeRuleSelect("세션 복구", [hit], stats)).toEqual([hit]);
		expect(codeRuleSelect("세션 복구", [hit], { n: 100, df: { ...stats.df, 복구: 20 } })).toEqual([]);
	});
});
