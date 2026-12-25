import { describe, expect, it } from "vitest";
import { type FileSurface, fileActionItems, primaryFileAction } from "./file-actions";

const t = (key: string) => key;
const file = (surface: FileSurface) => ({ path: "/p/report.pdf", dir: false, tabId: "t1", surface, t });

describe("a file's actions by where the person sits", () => {
	it("offers the computer's own apps only for a file that computer holds", () => {
		const ids = (surface: FileSurface) => fileActionItems(file(surface)).map(item => item.id);
		expect(ids("local")).toEqual(["open", "default-app", "reveal", "save", "copy"]);
		expect(ids("web")).toEqual(["open", "default-app", "reveal", "save", "copy"]);
		// A paired host's file: from the desktop window, and from a phone's page of it.
		expect(ids("remote")).toEqual(["open", "save", "copy"]);
		expect(ids("web-host")).toEqual(["open", "save", "copy"]);
	});

	it("saves to the device in hand", () => {
		expect(primaryFileAction(file("remote"))?.label).toBe("fileCard.saveHere");
		expect(primaryFileAction(file("web-host"))?.label).toBe("fileCard.savePhone");
	});
});
