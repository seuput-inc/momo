import { expect, it, vi } from "vitest";
import { hub } from "../core/hub";
import { visualDestination } from "./visual-navigation";

it("refuses navigation when the synchronous hub cannot answer", () => {
	const call = vi.spyOn(hub(), "callOnce").mockImplementationOnce(() => {
		throw new Error("hub unavailable");
	});
	try {
		expect(visualDestination("0123456789abcdef", "about:blank")).toBeNull();
	} finally {
		call.mockRestore();
	}
});
