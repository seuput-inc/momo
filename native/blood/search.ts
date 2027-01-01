import { decomposeHangul, hangulInitials, matchTier } from "../../src/renderer/lib/command-search";
import { fuzzyScore } from "../../src/renderer/lib/fuzzy-score";
import type { Compare } from "./verify";

export function verifySearch(compare: Compare) {
	const queries = [
		"",
		"a",
		"A",
		"abc",
		"aa",
		"ac",
		"ab c",
		"트",
		"틀",
		"ㅌㄹ",
		"ㅌ ㄹ",
		"트리",
		"모모",
		"ㅁㅁ",
		"한",
		"ㅎ",
		"ㄱㅏ",
		"괘",
		"ㄺ",
		"가",
		"값",
		"ㅗㅐ",
		"🍑",
		"🍑a",
		"/",
		" ",
		"a.b",
	];
	const targets = [
		...queries,
		"ABC",
		"a_b_c",
		"aaab",
		"a a b c",
		"aabc",
		"/Abc",
		"  ///abc ",
		"작업 트리",
		"트리 열기",
		"프로젝트리",
		"한글",
		"모 모",
		"괜찮아",
		"가나다",
		"읽기",
		"값 찾기",
		"🍑 /A",
		"ab🍑a",
		..." /-_.:,()[]·›\t\u3000".split("").map(c => "ba" + c + "a"),
	];
	const pairs = queries.flatMap(query => targets.map(target => ({ query, target })));
	compare("search_fuzzy", pairs, ({ query, target }) => fuzzyScore(query, target));
	const syllables = [
		...Array.from({ length: 11172 }, (_, i) => String.fromCharCode(0xac00 + i)),
		...Array.from({ length: 51 }, (_, i) => String.fromCharCode(0x3131 + i)),
		...targets,
		"\uabff",
		"\ud7a4",
		"한글 ABC 🍑",
	];
	compare("search_initials", syllables, hangulInitials);
	compare("search_jamo", syllables, decomposeHangul);
	compare("search_tier", pairs, ({ query, target }) => matchTier(query, target));
}
