/**
 * The Preview's search engine and home page prefs: what main stores, what the address field reads back, and a
 * custom template that could send the words, or the search itself, somewhere else is refused.
 */
import { describe, expect, it } from "vitest";
import {
	DEFAULT_PREVIEW_SEARCH,
	isPreviewHomePage,
	isPreviewSearch,
	PREVIEW_SEARCH_ENGINES,
	parsePreviewSearch,
	previewHomePage,
	previewSearchLabel,
	previewSearchTemplate,
	previewSearchUrl,
} from "./preview-search";

describe("preview search engine", () => {
	it("searches with Google, DuckDuckGo, Bing or a custom template, and offers no Kagi", () => {
		expect(PREVIEW_SEARCH_ENGINES).toEqual(["google", "duckduckgo", "bing", "custom"]);
		expect(PREVIEW_SEARCH_ENGINES as readonly string[]).not.toContain("kagi");
		expect(previewSearchUrl("a b&c", { engine: "google" })).toBe("https://www.google.com/search?q=a%20b%26c");
		expect(previewSearchUrl("a b", { engine: "duckduckgo" })).toBe("https://duckduckgo.com/?q=a%20b");
		expect(previewSearchUrl("a b", { engine: "bing" })).toBe("https://www.bing.com/search?q=a%20b");
		expect(previewSearchUrl("a b", { engine: "custom", template: "https://search.example/find?q=%s&lang=en" })).toBe(
			"https://search.example/find?q=a%20b&lang=en",
		);
		expect(previewSearchUrl("x", { engine: "custom", template: "http://localhost:8888/search/%s" })).toBe(
			"http://localhost:8888/search/x",
		);
		expect(previewSearchLabel("duckduckgo")).toBe("DuckDuckGo");
		expect(previewSearchLabel("custom")).toBeNull();
	});
	it("sends half an emoji as a replacement character instead of throwing", () => {
		expect(previewSearchUrl("\uD83D", DEFAULT_PREVIEW_SEARCH)).toBe("https://www.google.com/search?q=%EF%BF%BD");
	});
	it("keeps only a custom template whose words cannot move the search to another server", () => {
		for (const bad of [
			"",
			"https://search.example/?q=",
			"https://search.example/?q=%s&again=%s",
			"https://%s.example/",
			"https://search.example:%s/",
			"%s",
			"javascript:alert('%s')",
			"file:///search?q=%s",
			"data:text/html,%s",
			"ftp://search.example/?q=%s",
			"https://user:pw@search.example/?q=%s",
			"search.example/?q=%s",
			`https://search.example/?q=%s${"x".repeat(2100)}`,
			// Raw control characters the URL parser would quietly drop are refused, not stored as typed.
			"https://search.example/?q=%s&a=\tb",
			"https://search.example/\n?q=%s",
			"https://search.\rexample/?q=%s",
			"https://search.example/?q=%s\u007f&x=1",
			42,
			null,
		])
			expect(previewSearchTemplate(bad), String(bad)).toBeNull();
		expect(previewSearchTemplate("  https://search.example/?q=%s  ")).toBe("https://search.example/?q=%s");
	});
	it("stores a built-in engine or a usable custom one, and reads anything else as Google", () => {
		expect(isPreviewSearch({ engine: "bing" })).toBe(true);
		expect(isPreviewSearch({ engine: "custom", template: "https://s.example/?q=%s" })).toBe(true);
		for (const bad of [
			{ engine: "kagi" },
			{ engine: "custom" },
			{ engine: "custom", template: "https://%s.example/" },
			{ engine: "custom", template: " https://s.example/?q=%s" },
			{ engine: "google", template: "https://s.example/?q=%s" },
			"google",
			["google"],
			null,
		])
			expect(isPreviewSearch(bad), JSON.stringify(bad)).toBe(false);
		expect(parsePreviewSearch({ engine: "kagi" })).toEqual(DEFAULT_PREVIEW_SEARCH);
		expect(parsePreviewSearch({ engine: "custom", template: "javascript:%s" })).toEqual(DEFAULT_PREVIEW_SEARCH);
		expect(parsePreviewSearch({ engine: "duckduckgo" })).toEqual({ engine: "duckduckgo" });
		// A stored custom engine whose template went bad searches with Google, never with the bad address.
		expect(previewSearchUrl("x", { engine: "custom", template: "https://%s.evil/" })).toBe(
			"https://www.google.com/search?q=x",
		);
	});
});

describe("preview home page", () => {
	it("is an http(s) address or nothing", () => {
		expect(previewHomePage("https://example.com/")).toBe("https://example.com/");
		expect(previewHomePage("http://localhost:3000/")).toBe("http://localhost:3000/");
		for (const bad of ["", "   ", "javascript:alert(1)", "file:///etc/passwd", "https://u:p@example.com/", 7, null])
			expect(previewHomePage(bad), String(bad)).toBeNull();
		expect(isPreviewHomePage("")).toBe(true);
		expect(isPreviewHomePage("https://example.com/")).toBe(true);
		// Stored only as the address field normalizes it, so what is read back is what was saved.
		expect(isPreviewHomePage("https://example.com")).toBe(false);
		expect(isPreviewHomePage("data:text/html,x")).toBe(false);
		expect(isPreviewHomePage(undefined)).toBe(false);
	});
});
