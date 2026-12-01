import { describe, expect, it } from "vitest";
import {
	isPreviewProfileKey,
	PREVIEW_PROFILE_NAME_MAX,
	parsePreviewProfilesRequest,
	previewProfileName,
	previewProfilePartition,
} from "./preview-profiles";

const ID = "0123456789abcdef0123456789abcdef";
const TOKEN = "fedcba9876543210fedcba9876543210";

describe("preview profiles contract", () => {
	it("names a profile only by its 32-hex id, never a path", () => {
		expect(isPreviewProfileKey(ID)).toBe(true);
		for (const bad of ["", "..", `../${ID}`, ID.toUpperCase(), `${ID}0`, "C:\\x", "/tmp/x", 7, null])
			expect(isPreviewProfileKey(bad), String(bad)).toBe(false);
		expect(previewProfilePartition(ID)).toBe(`preview-profile-${ID}`);
		expect(() => previewProfilePartition("../x")).toThrow();
	});

	it("takes a trimmed name of 1 to 40 characters without control characters", () => {
		expect(previewProfileName("  Work  ")).toBe("Work");
		expect(previewProfileName("업무")).toBe("업무");
		expect(previewProfileName("x".repeat(PREVIEW_PROFILE_NAME_MAX))).not.toBeNull();
		for (const bad of ["", "   ", "x".repeat(PREVIEW_PROFILE_NAME_MAX + 1), "a\nb", "a\u0000b", 3])
			expect(previewProfileName(bad)).toBeNull();
	});

	it("accepts exactly one well-formed request and nothing else", () => {
		expect(parsePreviewProfilesRequest({ action: "list" })).toEqual({ action: "list" });
		expect(parsePreviewProfilesRequest({ action: "create", name: " Work " })).toEqual({
			action: "create",
			name: "Work",
		});
		expect(parsePreviewProfilesRequest({ action: "addExtension", profile: ID, token: TOKEN, consent: true })).toEqual(
			{
				action: "addExtension",
				profile: ID,
				token: TOKEN,
				consent: true,
			},
		);
		for (const bad of [
			null,
			"list",
			{ action: "list", path: "/x" },
			{ action: "delete", id: "../x" },
			{ action: "delete", id: ID, path: "C:\\" },
			{ action: "pickExtension", profile: ID, path: "C:\\ext" },
			{ action: "addExtension", profile: ID, token: TOKEN },
			{ action: "addExtension", profile: ID, token: TOKEN, consent: "yes" },
			{ action: "revokeExtension", profile: ID },
			{ action: "readCredentials", profile: ID },
		])
			expect(parsePreviewProfilesRequest(bad), JSON.stringify(bad)).toBeNull();
	});
});
