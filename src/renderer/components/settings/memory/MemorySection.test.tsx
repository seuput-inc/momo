import { act } from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { AiMemoryProject } from "../../../../shared/ai-memory";
import { rememberRead } from "../../../lib/last-read";
import { useAiMemoryStore } from "../../../stores/ai-memory";
import { useMemoryPageStore } from "../../../stores/memory-page";
import { SettingsNavigationProvider } from "../settings-navigation";
import { resetMemorySearchForTest } from "./MemorySearch";
import { MemorySection, resolveProject } from "./MemorySection";
import {
	API,
	APP,
	button,
	cleanup,
	click,
	fakeMemoryApi,
	handoff,
	installApi,
	memoryState,
	mount,
	PROJECT,
	q,
	qa,
	settle,
	submit,
	text,
	type,
} from "./memory-test-harness";

let api = fakeMemoryApi();
let navigated: string[] = [];

async function show(sub: string | undefined, state = memoryState()) {
	api.getState.mockResolvedValue(state);
	useAiMemoryStore.setState({ state });
	await mount(
		<SettingsNavigationProvider value={target => navigated.push(target)}>
			<MemorySection sub={sub} />
		</SettingsNavigationProvider>,
	);
}

beforeEach(() => {
	navigated = [];
	api = fakeMemoryApi();
	api.handoffs.mockResolvedValue([handoff("h1", "open")]);
	installApi(api);
});
afterEach(async () => {
	resetMemorySearchForTest();
	await cleanup();
});

describe("resolveProject", () => {
	it("prefers the pick, then the project named after the folder, then the newest", () => {
		const projects = [APP, API, { workspace: "default", project: "owner-momo", pages: 1, lastUpdated: null }];
		expect(resolveProject(projects, API, "/x/momo")).toBe(API);
		expect(resolveProject(projects, null, "/Users/me/momo")).toEqual({
			workspace: "default",
			project: "owner-momo",
		});
		expect(resolveProject(projects, null, "/Users/me/other")).toEqual(PROJECT);
		expect(resolveProject(projects, { workspace: "gone", project: "x" }, "")).toEqual(PROJECT);
		expect(resolveProject([], null, "/x")).toBeNull();
	});
});

describe("Memory page", () => {
	it("has seven tabs and the open-handoff count", async () => {
		await show(undefined);
		const tabs = qa("[role=tab]").map(tab => tab.textContent?.replace(/\d+$/, "").trim());
		expect(tabs).toEqual(["Overview", "Search", "Pages", "Handoffs", "Sessions", "Profile", "Maintenance"]);
		expect(qa("[role=switch]")).toHaveLength(0);
	});

	it("a tab is the settings sub-target", async () => {
		await show("handoffs");
		expect(q('[data-memory-tab="handoffs"]')).not.toBeNull();
		expect(api.handoffs).toHaveBeenCalledWith(PROJECT);
		await click(button("Pages"));
		expect(navigated).toContain("memory:pages");
	});

	it("a section's request to open a page moves to Pages", async () => {
		await show("search");
		await act(async () => useMemoryPageStore.getState().openPage({ ...PROJECT, path: "notes/a.md" }));
		await settle();
		expect(navigated).toContain("memory:pages");
	});

	it("a memory that is unavailable shows the overview only, with no tabs", async () => {
		await show("pages", memoryState({ phase: "unsupported", unsupported: "platform", stats: null }));
		expect(qa("[role=tab]")).toHaveLength(0);
		expect(q("[data-memory-status]")).not.toBeNull();
		expect(api.projects).not.toHaveBeenCalled();
	});

	it("a project list that timed out shows Try again, which reads it again", async () => {
		api.projects.mockRejectedValueOnce(new Error("Memory did not answer in time"));
		await show(undefined);
		expect(text("[data-memory-scope]")).toBe("Memory is busy and didn't list the projects in time");
		expect(document.body.textContent).not.toContain("Nothing remembered yet");
		await click(q("[data-memory-scope-failed] button"));
		expect(api.projects).toHaveBeenCalledTimes(2);
		expect(text("[data-memory-scope]")).toBe("2 projects");
		expect(q("[data-memory-scope-failed]")).toBeNull();
	});

	it("a tab whose project list failed shows Try again, not 'nothing remembered'", async () => {
		api.projects.mockRejectedValueOnce(new Error("boom"));
		await show("pages");
		expect(q("[data-memory-empty]")).toBeNull();
		expect(text("[data-memory-projects-failed]")).toContain("Couldn't read the projects");
		await click(q("[data-memory-projects-failed] button"));
		expect(api.projects).toHaveBeenCalledTimes(2);
		expect(api.pages).toHaveBeenLastCalledWith(PROJECT);
	});

	it("a remembered empty list never hides a failed read: the failure and Try again show, on Overview and a tab", async () => {
		rememberRead(undefined, "memory:projects", []);
		api.projects.mockRejectedValue(new Error("Memory did not answer in time"));
		await show(undefined);
		expect(text("[data-memory-scope]")).toBe("Memory is busy and didn't list the projects in time");
		expect(q("[data-memory-scope-failed] button")).not.toBeNull();
		expect(document.body.textContent).not.toContain("Nothing remembered yet");
		await cleanup();
		installApi(api);
		rememberRead(undefined, "memory:projects", []);
		await show("pages");
		expect(q("[data-memory-empty]")).toBeNull();
		expect(text("[data-memory-projects-failed]")).toContain("Memory is busy");
	});

	it("Try again stays pressed while the read is in flight, so it never sends a second one", async () => {
		let answer: (value: AiMemoryProject[]) => void = () => {};
		api.projects
			.mockRejectedValueOnce(new Error("boom"))
			.mockReturnValueOnce(new Promise<AiMemoryProject[]>(resolve => (answer = resolve)));
		await show(undefined);
		const retry = () => q("[data-memory-scope-failed] button");
		expect(retry()?.hasAttribute("disabled")).toBe(false);
		await click(retry());
		expect(api.projects).toHaveBeenCalledTimes(2);
		expect(retry()?.hasAttribute("disabled")).toBe(true);
		await act(async () => answer([APP, API]));
		await settle();
		expect(api.projects).toHaveBeenCalledTimes(2);
		expect(text("[data-memory-scope]")).toBe("2 projects");
	});

	it("a tab with no project never says nothing is remembered while the store holds memory or its counts are unknown", async () => {
		api.projects.mockResolvedValue([]);
		await show("pages", memoryState({ stats: { pages: 1, sessions: 1, observations: 2, diskBytes: 10 } }));
		expect(q("[data-memory-empty]")).toBeNull();
		expect(document.body.textContent).not.toContain("Nothing remembered yet.");
		expect(text("[data-memory-unsorted]")).toBe("Nothing filed under a project yet");
		await cleanup();
		installApi(api);
		await show("pages", memoryState({ stats: null }));
		expect(q("[data-memory-empty]")).toBeNull();
		expect(text("[data-memory-unsorted]")).toBe("Not known yet");
		await cleanup();
		installApi(api);
		await show("pages", memoryState({ stats: { pages: 0, sessions: 0, observations: 0, diskBytes: 0 } }));
		expect(text("[data-memory-empty]")).toBe("Nothing remembered yet.");
	});

	it("an empty project list of an empty store says nothing is remembered yet", async () => {
		api.projects.mockResolvedValue([]);
		await show(undefined, memoryState({ stats: { pages: 0, sessions: 0, observations: 0, diskBytes: 0 } }));
		expect(text("[data-memory-scope]")).toBe("Nothing remembered yet");
	});

	it("the project selector changes what the tabs read", async () => {
		await show("pages");
		expect(api.pages).toHaveBeenLastCalledWith(PROJECT);
		const select = q("[data-memory-project]");
		await act(async () => {
			const key = Object.getOwnPropertyNames(select).find(name => name.startsWith("__reactProps$")) as string;
			const props = (select as unknown as Record<string, { onChange: (event: unknown) => void }>)[key];
			props?.onChange({ target: { value: "work/api" } });
		});
		await settle();
		expect(api.pages).toHaveBeenLastCalledWith({ workspace: "work", project: "api" });
	});

	it("on Search the project picker's first option searches every project, with no second scope control", async () => {
		await show("search");
		const select = q("[data-memory-project]");
		expect(qa("[data-memory-project] option").map(option => option.textContent)[0]).toBe("All projects");
		expect(button("This project")).toBeNull();
		await act(async () => {
			const key = Object.getOwnPropertyNames(select).find(name => name.startsWith("__reactProps$")) as string;
			const props = (select as unknown as Record<string, { onChange: (event: unknown) => void }>)[key];
			props?.onChange({ target: { value: "*" } });
		});
		await settle();
		await type(q("[data-memory-search] input"), "sqlite");
		await submit(q("[data-memory-search] form"));
		expect(api.search).toHaveBeenLastCalledWith("sqlite", undefined);
	});
});
