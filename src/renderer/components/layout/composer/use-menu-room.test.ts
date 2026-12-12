import { expect, it } from "vitest";
import { menuPlacement } from "./use-menu-room";

it("keeps the menu above a normal field and inside an expanded or short pane", () => {
	expect(menuPlacement(500, 590, 550, false)).toEqual({ inside: false, inset: 0, room: 484 });
	expect(menuPlacement(16, 590, 550, true)).toEqual({ inside: true, inset: 44, room: 538 });
	expect(menuPlacement(88, 208, 168, false)).toEqual({ inside: true, inset: 44, room: 156 });
});
