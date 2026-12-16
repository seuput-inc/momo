import { expect, it } from "vitest";
import { isPathWithin, normalizeSessionPathKey } from "./session-path-match";

it.each([
	["/w/agent-1", "/w/agent-1", true],
	["/w/agent-1/", "/w/agent-1/native", true],
	["/w/agent-1", "/w/agent-10", false],
	// A step up is taken before the folders are compared, whichever of the two spells one.
	["/w/agent-1", "/w/agent-1/../agent-10", false],
	["/w/agent-1", "/w/agent-1/native/../../agent-10/src", false],
	["/w/agent-1", "/w/agent-1/..", false],
	["/w/agent-1", "/w/agent-1/./native/../docs", true],
	["/w/agent-1", "/w/agent-10/../agent-1/docs", true],
	["/w/agent-1/../agent-10", "/w/agent-10/docs", true],
	["/w/agent-1/../agent-10", "/w/agent-1/docs", false],
	["/private/tmp/agent-1", "/tmp/x/../agent-1/docs", true],
	// The root has nothing above it.
	["/w/agent-1", "/../../w/agent-1/docs", true],
	["/", "/w/../..", true],
	["C:\\w\\agent-1", "c:\\w\\agent-1\\..\\agent-10", false],
	["C:\\w\\agent-1", "C:/w/agent-1/native/../docs", true],
	["C:\\w\\agent-1", "C:\\..\\..\\w\\agent-1\\docs", true],
	["C:\\w\\agent-1", "\\\\?\\C:\\w\\agent-1\\..\\agent-10", false],
	// Nor has a drive or a share: no step up leads to another one.
	["D:\\w", "C:\\..\\D:\\w\\docs", false],
	["\\\\nas\\w\\agent-1", "\\\\NAS\\w\\agent-1\\docs", true],
	["\\\\nas\\w\\agent-1", "\\\\nas\\w\\agent-1\\..\\agent-10", false],
	["\\\\nas\\w\\agent-1", "\\\\nas\\w\\..\\..\\agent-1\\docs", true],
	["\\\\nas\\w\\agent-1", "\\\\nas\\other\\..\\w\\agent-1\\docs", false],
	// Two letters of a POSIX name, not a step up.
	["/w/agent-1", "/w/agent-1/a\\..\\b", true],
	["/w/a\\..", "/w/a\\../docs", true],
	// Nothing says where these start, so a step up in one is never followed.
	["wsl://ubuntu/w/agent-1", "wsl://ubuntu/w/agent-1/docs", true],
	["wsl://ubuntu/w/agent-1", "wsl://ubuntu/w/agent-1/../agent-10", false],
	["w/agent-1", "w/agent-1/../agent-10", false],
])("%s holds %s: %s (#762)", (root, folder, within) => {
	expect(isPathWithin(folder, root)).toBe(within);
});

it("keeps a step up in a session's own key, where a link on the way may lead elsewhere", () => {
	expect(normalizeSessionPathKey("/w/agent-1/../agent-10/s.jsonl")).toBe("/w/agent-1/../agent-10/s.jsonl");
});
