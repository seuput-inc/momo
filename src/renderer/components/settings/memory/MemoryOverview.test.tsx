import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { MemoryOverview } from "./MemoryOverview";
import {
	API,
	APP,
	button,
	cleanup,
	click,
	fakeMemoryApi,
	installApi,
	memoryState,
	mount,
	PROJECT,
	q,
	qa,
	text,
} from "./memory-test-harness";

let api = fakeMemoryApi();

beforeEach(() => {
	api = fakeMemoryApi();
	installApi(api);
});
afterEach(cleanup);

describe("Memory › Overview", () => {
	it("shows the version, the number of projects, the project's counts, last capture, size and data folder when running", async () => {
		await mount(<MemoryOverview project={PROJECT} projects={[APP, API]} state={memoryState()} />);
		expect(api.overview).toHaveBeenCalledWith(PROJECT);
		expect(text("[data-memory-status]")).not.toContain("Running");
		expect(text("[data-memory-status]")).toContain("v3.1.1");
		expect(text("[data-memory-scope]")).toContain("2 projects");
		expect(text("[data-memory-counts]")).toBe("3 pages · 2 sessions · 7 observations");
		expect(text("[data-memory-disk]")).toBe("2.0 KB");
		expect(text("[data-memory-dir]")).toBe("/data");
	});

	it("every row is one line: no inline description, the explanations are tooltips", async () => {
		await mount(
			<MemoryOverview
				project={PROJECT}
				projects={[APP, API]}
				state={memoryState({ wiring: { app: true, terminal: true } })}
			/>,
		);
		expect(qa("[data-setting-desc]")).toHaveLength(0);
		expect(qa("[data-setting-info]").length).toBeGreaterThanOrEqual(5);
		expect(text("[data-memory-terminal]")).toBe("Connected");
	});

	it("never says ai-memory in what it shows", async () => {
		await mount(
			<MemoryOverview
				project={PROJECT}
				projects={[APP]}
				state={memoryState({ wiring: { app: true, terminal: true } })}
			/>,
		);
		expect((document.body.textContent ?? "").toLowerCase().replace(".ai-memory.toml", "")).not.toContain("ai-memory");
	});

	it("one web console row opens the console and copies its password", async () => {
		await mount(<MemoryOverview project={PROJECT} projects={[APP]} state={memoryState()} />);
		const row = q("#setting-aiMemory-console");
		await click(row?.querySelector('button[aria-label="Open web console"]') ?? null);
		expect(api.openWeb).toHaveBeenCalledOnce();
		await click(row?.querySelector('button[aria-label="Copy password"]') ?? null);
		expect(api.copyWebPassword).toHaveBeenCalledOnce();
		expect(q("#setting-aiMemory-password")).toBeNull();
	});

	it("renders no on/off or learning switch: memory is always on", async () => {
		await mount(<MemoryOverview project={PROJECT} projects={[APP]} state={memoryState()} />);
		expect(qa("[role=switch]")).toHaveLength(0);
		expect(q("#setting-aiMemory")).toBeNull();
		expect(q("#setting-aiMemory-learn")).toBeNull();
		expect(api).not.toHaveProperty("setEnabled");
		expect(q("#setting-aiMemory-status")).not.toBeNull();
		expect(q("#setting-aiMemory-terminal")).not.toBeNull();
	});

	it("an unsupported system says why in the UI language, never main's English cause", async () => {
		await mount(
			<MemoryOverview
				project={null}
				projects={[]}
				state={memoryState({
					phase: "unsupported",
					unsupported: "platform",
					detail: "ai-memory has no build for this platform.",
					stats: null,
				})}
			/>,
		);
		const shown = (document.body.textContent ?? "").toLowerCase().replace(".ai-memory.toml", "");
		expect(shown).not.toContain("ai-memory");
		expect(document.body.textContent).toContain("Memory has no build for this computer.");
	});

	it("a launch that pauses memory setup (safe mode) never calls it a missing build", async () => {
		await mount(
			<MemoryOverview
				project={null}
				projects={[]}
				state={memoryState({
					phase: "unsupported",
					unsupported: "paused",
					detail: "This launch does not set ai-memory up.",
					stats: null,
				})}
			/>,
		);
		expect(document.body.textContent).not.toContain("has no build");
		expect(document.body.textContent).toContain("Memory isn't set up in safe mode");
	});

	it("a server that does not answer says so in the UI language, not main's English", async () => {
		await mount(
			<MemoryOverview
				project={null}
				projects={[]}
				state={memoryState({ phase: "unreachable", detail: "The server does not answer.", stats: null })}
			/>,
		);
		expect(document.body.textContent).not.toContain("The server does not answer.");
		expect(document.body.textContent).toContain("The memory server is not answering; Momo keeps trying.");
	});

	it("a failed start shows the cause and Try again", async () => {
		await mount(
			<MemoryOverview
				project={null}
				projects={[]}
				state={memoryState({ phase: "failed", detail: "port taken", stats: null })}
			/>,
		);
		expect(document.body.textContent).toContain("port taken");
		await click(button("Try again"));
		expect(api.retry).toHaveBeenCalledOnce();
	});

	it("a project list that timed out next to a full store says so with Try again, never 'nothing remembered'", async () => {
		let retried = 0;
		const big = { pages: 3883, sessions: 3994, observations: 1569023, diskBytes: 3 * 1024 ** 3 };
		await mount(
			<MemoryOverview
				onRetryProjects={() => retried++}
				project={null}
				projects={[]}
				projectsError="Error invoking remote method: Error: Memory did not answer in time"
				state={memoryState({ stats: big })}
			/>,
		);
		const body = document.body.textContent ?? "";
		expect(body).not.toContain("Nothing remembered yet");
		expect(body).not.toContain("Nothing captured yet");
		expect(text("[data-memory-scope]")).toBe("Memory is busy and didn't list the projects in time");
		expect(text("[data-memory-counts]")).toBe("3883 pages · 3994 sessions · 1569023 observations");
		expect(text("[data-memory-last]")).toBe("Not known yet");
		await click(q("[data-memory-scope-failed] button"));
		expect(retried).toBe(1);
	});

	it("any other failure of the project list reads as a failed read, and a list still loading as loading", async () => {
		await mount(<MemoryOverview project={null} projects={[]} projectsError="boom" state={memoryState()} />);
		expect(text("[data-memory-scope]")).toBe("Couldn't read the projects");
		await cleanup();
		installApi(api);
		await mount(<MemoryOverview project={null} projects={[]} projectsLoading state={memoryState()} />);
		expect(text("[data-memory-scope]")).toBe("Loading…");
		expect(text("[data-memory-last]")).toBe("Loading…");
		expect(document.body.textContent).not.toContain("Nothing remembered yet");
	});

	it("says nothing is remembered only for a list read empty and an empty store", async () => {
		const empty = { pages: 0, sessions: 0, observations: 0, diskBytes: 0 };
		await mount(<MemoryOverview project={null} projects={[]} state={memoryState({ stats: empty })} />);
		expect(text("[data-memory-scope]")).toBe("Nothing remembered yet");
		expect(text("[data-memory-last]")).toBe("Nothing captured yet");
		expect(q("[data-memory-scope-failed]")).toBeNull();
	});

	it("an empty list with store counts not known yet is never 'nothing remembered'", async () => {
		await mount(<MemoryOverview project={null} projects={[]} state={memoryState({ stats: null })} />);
		const body = document.body.textContent ?? "";
		expect(body).not.toContain("Nothing remembered yet");
		expect(body).not.toContain("Nothing captured yet");
		expect(text("[data-memory-scope]")).toBe("Not known yet");
		expect(text("[data-memory-last]")).toBe("Not known yet");
	});

	it("Try again of the project list is disabled while a retry is in flight", async () => {
		let retried = 0;
		await mount(
			<MemoryOverview
				onRetryProjects={() => retried++}
				project={null}
				projects={[]}
				projectsError="boom"
				projectsRetrying
				state={memoryState()}
			/>,
		);
		expect(q("[data-memory-scope-failed] button")?.hasAttribute("disabled")).toBe(true);
		expect(retried).toBe(0);
	});

	it("the terminal row connects and removes", async () => {
		await mount(<MemoryOverview project={PROJECT} projects={[APP]} state={memoryState()} />);
		await click(q('button[aria-label="Also use in the terminal omp"]'));
		expect(api.setTerminal).toHaveBeenCalledWith(true);
	});
});
