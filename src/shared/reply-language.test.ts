import { describe, expect, it } from "vitest";
import { replyLanguageInstruction } from "../../resources/gui-bridge/modes/reply-language-contracts";
import { ASSIGNMENT_TITLE_PREFIX } from "../../resources/gui-bridge/modes/subagent-title-contracts";
import { parseReplyLanguagePref, REPLY_LANGUAGE_CHOICES, replyLanguageTag } from "./reply-language";

describe("replyLanguageTag", () => {
	it("keeps the language and an unusual script, drops the region", () => {
		expect(replyLanguageTag("ko-KR")).toBe("ko");
		expect(replyLanguageTag("pt_BR")).toBe("pt");
		expect(replyLanguageTag("zh-CN")).toBe("zh");
		expect(replyLanguageTag("zh-TW")).toBe("zh-Hant");
		expect(replyLanguageTag("qaa")).toBeUndefined();
		expect(replyLanguageTag("zh-Hant-HK")).toBe("zh-Hant");
		for (const tag of [undefined, "", "not a tag", "und"]) expect(replyLanguageTag(tag)).toBeUndefined();
	});
});

describe("parseReplyLanguagePref", () => {
	it("reads unknown stored values as auto", () => {
		expect(parseReplyLanguagePref("Klingon")).toBe("auto");
		expect(parseReplyLanguagePref(3)).toBe("auto");
		for (const choice of REPLY_LANGUAGE_CHOICES) expect(parseReplyLanguagePref(choice)).toBe(choice);
	});
});

describe("replyLanguageInstruction", () => {
	// The renderer reads the delegated titles back by this prefix, and the core renders the same file for a chat on
	// another backend (sidecar/person_rules.rs).
	it("asks for delegated titles under the prefix the app reads", () => {
		expect(replyLanguageInstruction("Korean")).toContain(`${ASSIGNMENT_TITLE_PREFIX} `);
		expect(replyLanguageInstruction("Korean")).not.toContain("{language}");
	});
});
