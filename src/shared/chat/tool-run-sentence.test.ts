import { describe, expect, it } from "vitest";
import { toolRunCategory, toolRunClauses, toolRunSentence } from "./tool-run-sentence";

const words = {
	clause: (category: string, count: number, live: boolean) => `${live ? "Doing" : "Did"} ${category} ${count}`,
	pair: (first: string, second: string) => `${first} and ${second}`,
	list: (leading: readonly string[], last: string) => `${leading.join(", ")}, and ${last}`,
	continuation: (clause: string) => `${clause[0]?.toLowerCase()}${clause.slice(1)}`,
};

describe("tool run sentence (Orca's run header)", () => {
	it("classifies stock and Claude tool names, an MCP tool by its prefix", () => {
		expect(toolRunCategory("read")).toBe("read");
		expect(toolRunCategory("Grep")).toBe("search");
		expect(toolRunCategory("bash")).toBe("command");
		expect(toolRunCategory("apply_patch")).toBe("fileChange");
		expect(toolRunCategory("mcp__linear__list_issues")).toBe("mcp");
		expect(toolRunCategory("task")).toBe("agents");
		expect(toolRunCategory("something_new")).toBe("other");
	});

	it("counts categories in first-use order", () => {
		expect(toolRunClauses(["bash", "read", "bash", "edit", "read"])).toEqual([
			{ category: "command", count: 2 },
			{ category: "read", count: 2 },
			{ category: "fileChange", count: 1 },
		]);
	});

	it("joins one, two and three clauses, capitalizing only the first", () => {
		expect(toolRunSentence(["read"], {}, words)).toBe("Did read 1");
		expect(toolRunSentence(["read", "bash"], {}, words)).toBe("Did read 1 and did command 1");
		expect(toolRunSentence(["read", "bash", "edit"], { live: true }, words)).toBe(
			"Doing read 1, doing command 1, and doing fileChange 1",
		);
		expect(toolRunSentence([], {}, words)).toBeNull();
	});
});
