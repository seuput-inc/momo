import { describe, expect, it } from "vitest";
import { schemaSettingText } from "./schema-i18n";

describe("schemaSettingText", () => {
	// omp 19.4's Advanced rows without stock `ui` text showed their raw keys in both languages.
	it("names the Advanced rows stock leaves unlabelled in English and Korean", () => {
		for (const path of ["auth.encrypt", "toolInterceptor.rules"]) {
			for (const lang of ["en", "ko"] as const) {
				const text = schemaSettingText(lang, path);
				expect(text?.label, `${lang} ${path}`).toBeTruthy();
				expect(text?.description, `${lang} ${path}`).toBeTruthy();
			}
		}
	});

	it("leaves English to the schema for a setting stock labels itself", () => {
		expect(schemaSettingText("en", "toolInterceptor.enabled")).toBeUndefined();
		expect(schemaSettingText("ko", "toolInterceptor.enabled")?.label).toBe("도구 호출 차단");
	});
});
