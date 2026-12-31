import { describe, expect, it } from "vitest";
import { schemaSettingText } from "./schema-i18n";

describe("schemaSettingText", () => {
	// Advanced rows without stock `ui` text showed their raw keys in both languages.
	it("names the Advanced rows stock leaves unlabelled in English and Korean", () => {
		for (const path of [
			"auth.broker.extensions",
			"auth.encrypt",
			"auth.gateway.extensions",
			"modelPreset",
			"plugins.doctor.loadExtensions",
			"providers.antigravity-cli.conversationSweep",
			"spotlight.experiment.find",
			"task.agentSpotlightOverrides",
			"toolInterceptor.rules",
			"tools.textToolCallModels",
		]) {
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
