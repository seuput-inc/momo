import { describe, expect, it } from "vitest";
import { scrubUpdateText } from "./update-redaction";

describe("scrubUpdateText", () => {
	it("drops the token and every URL, signed ones included", () => {
		const token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
		const text = `request to https://user:pw@objects.example.com/a/b?X-Amz-Signature=abc123&token=${token} failed with ${token}`;
		const out = scrubUpdateText(text, [token]);
		expect(out).toBe("request to <url> failed with <token>");
		expect(out).not.toContain("example.com");
		expect(out).not.toContain("Signature");
	});

	it("redacts what the diagnostics redactor knows and cuts a long reason", () => {
		expect(scrubUpdateText("Bearer abcdefghijklmnop rejected")).not.toContain("abcdefghijklmnop");
		expect(scrubUpdateText("x".repeat(1000))).toHaveLength(301);
	});

	it("keeps an ordinary reason and its version numbers", () => {
		expect(scrubUpdateText("Download failed (416) for 0.39.0")).toBe("Download failed (416) for 0.39.0");
	});
});
