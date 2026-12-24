import { expect, it } from "vitest";
import { parseLaunchIncident } from "./launch-incident";

it("reads back only a well-formed incident", () => {
	const incident = { kind: "hang", at: 5, detail: "main-thread-hang\nMain thread stalled for 12s" };
	expect(parseLaunchIncident(JSON.parse(JSON.stringify(incident)))).toEqual(incident);
	expect(parseLaunchIncident(null)).toBeNull();
	expect(parseLaunchIncident({ kind: "crash", at: 1, detail: "x" })).toBeNull();
});
