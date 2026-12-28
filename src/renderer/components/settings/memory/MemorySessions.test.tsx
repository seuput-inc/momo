import { afterEach, beforeEach, describe, expect, it, onTestFinished } from "vitest";
import type { AiMemorySession } from "../../../../shared/ai-memory";
import { quietBots } from "../../../dev-harness/fixture-quiet-bot";
import { useBotsStore } from "../../../stores/bots";
import { MemorySessions } from "./MemorySessions";
import { button, cleanup, click, fakeMemoryApi, installApi, mount, PROJECT, q, qa, text } from "./memory-test-harness";

const SESSION: AiMemorySession = {
	id: "s-1",
	cwd: "/work/app",
	agent: "omp",
	startedAt: "2026-10-18T09:00:00Z",
	endedAt: null,
	observations: 60,
	consolidation: "failed",
};

let api = fakeMemoryApi();

beforeEach(() => {
	api = fakeMemoryApi();
	api.sessions.mockResolvedValue([SESSION]);
	api.observations.mockImplementation(async (_project, _id, offset = 0) => ({
		session: SESSION,
		observations: [
			{
				id: `o-${offset}`,
				kind: "user-prompt",
				title: "Prompt",
				body: offset === 0 ? "x".repeat(500) : "second page",
				createdAt: "2026-10-18T09:01:00Z",
			},
		],
		total: 60,
		offset,
	}));
	installApi(api);
});
afterEach(cleanup);

describe("Memory › Sessions", () => {
	it("lists sessions by folder with status, a counted glyph and no agent name for omp", async () => {
		await mount(<MemorySessions project={PROJECT} />);
		const row = text('[data-memory-session="s-1"]');
		expect(row).toContain("app");
		expect(row).not.toContain("omp");
		expect(row).toContain("60 observations");
		expect(row).toContain("Open");
		expect(row).toContain("Page failed");
	});

	it("shows the local bot name in the list and observation header while querying the original project", async () => {
		const { state } = useBotsStore.getState();
		onTestFinished(() => useBotsStore.setState({ state }));
		const folder = "/fixture/.momo/bots/모모-2";
		const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, name: "모모", folder };
		const bots = [{ ...bot, name: "Peer", device: "peer" }, bot];
		useBotsStore.setState({ state: { ...state, bots } });
		api.sessions.mockResolvedValue([
			{ ...SESSION, cwd: folder },
			{ ...SESSION, id: "other", cwd: folder, agent: "other" },
			{ ...SESSION, id: "project", cwd: "/work/모모-2" },
		]);
		await mount(<MemorySessions project={PROJECT} />);
		const row = '[data-memory-session="s-1"] button';
		expect(text(row)).toBe("모모");
		expect(q(row)?.getAttribute("title")).toBe("모모");
		expect(text('[data-memory-session="other"] button')).toBe("other · 모모");
		const projectRow = '[data-memory-session="project"] button';
		expect(text(projectRow)).toBe("모모-2");
		expect(q(projectRow)?.getAttribute("title")).toBe("/work/모모-2");
		await click(q(row));
		expect(api.observations).toHaveBeenCalledWith(PROJECT, SESSION.id, 0);
		const heading = "[data-memory-observations] header > span[title]";
		expect(text(heading)).toBe("모모");
		expect(q(heading)?.getAttribute("title")).toBe("모모");
	});

	it("opens the raw observations read-only, collapses long bodies and pages by 50", async () => {
		await mount(<MemorySessions project={PROJECT} />);
		await click(q('[data-memory-session="s-1"] button'));
		expect(api.observations).toHaveBeenCalledWith(PROJECT, "s-1", 0);
		expect(text("[data-memory-observations] header > span[title]")).toBe(SESSION.cwd);
		expect(text("[data-memory-observation]")).toContain("Prompt");
		expect(text("[data-memory-observation]")).not.toContain("user-prompt");
		expect(text("[data-memory-observation] pre").endsWith("…")).toBe(true);
		await click(button("Show more"));
		expect(text("[data-memory-observation] pre").length).toBe(500);
		await click(button("Next"));
		expect(api.observations).toHaveBeenLastCalledWith(PROJECT, "s-1", 50);
		expect(text("[data-memory-observation]")).toContain("second page");
		expect(qa("[data-memory-observations-pager]")).toHaveLength(1);
	});

	it("says so when nothing was recorded", async () => {
		api.sessions.mockResolvedValue([]);
		await mount(<MemorySessions project={PROJECT} />);
		expect(text("[data-memory-empty]")).toContain("No sessions recorded yet.");
	});
});
