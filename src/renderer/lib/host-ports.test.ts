import { afterEach, describe, expect, it, vi } from "vitest";
import { hostPortUrl, hostTabCannotOpen, hostTabUrl } from "./host-ports";

const globals = globalThis as Record<string, unknown>;

afterEach(() => {
	delete globals.window;
});

describe("a paired host tab's servers in this computer's Preview", () => {
	it("opens the stand-in it was given, and no other address on this computer's loopback", async () => {
		const hostPort = vi.fn(async () => "http://localhost:5173/");
		globals.window = { omp: { preview: { hostPort } } };
		expect(hostTabCannotOpen("http://localhost:5173/")).toBe(true);

		expect(await hostPortUrl("tab-1", 5173)).toBe("http://localhost:5173/");
		expect(hostPort).toHaveBeenCalledWith("tab-1", 5173);
		expect(hostTabCannotOpen("http://localhost:5173/app?x=1")).toBe(false);
		// Another loopback port is this computer's own, not the host tab's.
		expect(hostTabCannotOpen("http://localhost:5174/")).toBe(true);
		expect(hostTabCannotOpen("http://127.0.0.1:3000/")).toBe(true);
		// A web address is not this computer's: the host tab opens it as any page.
		expect(hostTabCannotOpen("https://example.com/")).toBe(false);
	});

	it("turns the host's own localhost address into its stand-in, path and query kept", async () => {
		const hostPort = vi.fn(async () => "http://localhost:61000/");
		globals.window = { omp: { preview: { hostPort } } };
		expect(await hostTabUrl("tab-1", "http://127.0.0.1:8080/docs?q=1#top")).toBe(
			"http://localhost:61000/docs?q=1#top",
		);
		expect(hostPort).toHaveBeenCalledWith("tab-1", 8080);
		// The stand-in it became and any web address open as they are.
		expect(await hostTabUrl("tab-1", "http://localhost:61000/docs")).toBe("http://localhost:61000/docs");
		expect(await hostTabUrl("tab-1", "https://example.com/")).toBe("https://example.com/");
		expect(hostPort).toHaveBeenCalledTimes(1);
	});
});
