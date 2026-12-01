/**
 * A window's sidebar follows a local profile change made anywhere: its project list is read again and another
 * profile's projects are not listed. A project's Move to profile sends the active profile as the source, so the core
 * can refuse a move made from a list another window already changed.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProfilesRequest, ProfilesState } from "../../shared/profiles";
import type { SidebarProjectsRequest, SidebarProjectsState } from "../../shared/sidebar-projects";
import { ProjectProfileDialog } from "../components/layout/sidebar/ProjectProfileDialog";
import { I18nProvider, translate } from "../lib/i18n";
import { resetLastReadForTest } from "../lib/last-read";
import { useProfiles } from "./profiles";
import { useProjectList, useSidebarProjects } from "./sidebar-projects";
import { useToastStore } from "./toast";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

/** What main answers for this computer's list: the whole list, with what the active profile does not own. */
let mainList: SidebarProjectsState;
const sidebarCommand = vi.fn(async (_request: SidebarProjectsRequest, _device?: string) => mainList);
let core: ProfilesState;
let refuse: string | null = null;
const changed = new Set<(state: ProfilesState) => void>();
const profilesCommand = vi.fn(async (request: ProfilesRequest) => {
	if (request.action === "list") return core;
	if (refuse) throw new Error(`[${refuse}] refused`);
	return { state: core, sameName: request.action === "transfer" ? ["/personal/app"] : undefined };
});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: {
		sidebarProjects: { command: sidebarCommand, onState: () => () => {} },
		profiles: {
			command: profilesCommand,
			onChanged: (callback: (state: ProfilesState) => void) => {
				changed.add(callback);
				return () => changed.delete(callback);
			},
		},
	},
});

const roots: Root[] = [];
let shown: string[] = [];

function ProjectNames() {
	shown = useProjectList().projects.map(project => project.path);
	return null;
}

async function render(node: React.ReactNode): Promise<void> {
	const root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root.render(<I18nProvider>{node}</I18nProvider>);
	});
	await act(async () => {
		await Promise.resolve();
	});
	roots.push(root);
}

function reactProps(element: object): Record<string, (event: object) => void> {
	const record = element as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	if (!key) throw new Error("react props not found");
	return record[key] as Record<string, (event: object) => void>;
}

beforeEach(() => {
	resetLastReadForTest();
	refuse = null;
	mainList = {
		projects: [
			{ path: "/work/app", addedAt: 1 },
			{ path: "/clients/app", addedAt: 2 },
		],
		removed: [],
		worktrees: {},
	};
	core = {
		active: "default",
		profiles: [
			{ id: "default", name: "", createdAt: 1, projects: ["/work/app"] },
			{ id: "p-work", name: "Work", createdAt: 2, projects: ["/clients/app"] },
		],
	};
});

afterEach(async () => {
	for (const root of roots) {
		await act(async () => {
			root.unmount();
		});
	}
	roots.length = 0;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useSidebarProjects.getState().reset();
	useProfiles.getState().reset();
	useToastStore.setState({ toasts: [] });
	changed.clear();
	vi.clearAllMocks();
});

describe("the sidebar across a profile change", () => {
	it("reads the list again when any window changes profiles, and lists only the active profile's projects", async () => {
		mainList = { ...mainList, foreign: ["/clients/app"] };
		await render(<ProjectNames />);
		expect(shown).toEqual(["/work/app"]);
		const reads = sidebarCommand.mock.calls.length;

		// Another window switched to Work: main's list now names /work/app as the other profile's.
		mainList = { ...mainList, foreign: ["/work/app"] };
		await act(async () => {
			for (const listener of changed) listener({ ...core, active: "p-work" });
		});
		await vi.waitFor(() => expect(sidebarCommand.mock.calls.length).toBe(reads + 1));
		await act(async () => {
			await sidebarCommand.mock.results.at(-1)?.value;
		});
		expect(sidebarCommand.mock.calls.at(-1)).toEqual([{ action: "get" }, undefined]);
		expect(shown).toEqual(["/clients/app"]);
	});

	it("stops following once no list is mounted", async () => {
		await render(<ProjectNames />);
		expect(changed.size).toBe(1);
		for (const root of roots) await act(async () => root.unmount());
		roots.length = 0;
		expect(changed.size).toBe(0);
	});
});

describe("Move to profile", () => {
	async function moveTo(id: string): Promise<void> {
		await render(<ProjectProfileDialog cwd="/work/app" name="app" onClose={() => {}} />);
		// The other profiles only: the active one is where the project already is.
		expect(document.querySelector('[data-choice="default"]')).toBeNull();
		const choice = document.querySelector(`[data-choice="${id}"]`);
		if (!choice) throw new Error(`${id} missing`);
		await act(async () => reactProps(choice).onClick?.({ preventDefault() {}, currentTarget: choice }));
		const form = document.querySelector("#project-profile-move");
		if (!form) throw new Error("form missing");
		await act(async () => reactProps(form).onSubmit({ preventDefault() {} }));
		await act(async () => {
			await Promise.resolve();
		});
	}

	it("moves from the active profile and says a namesake in the target stays separate", async () => {
		await moveTo("p-work");
		expect(profilesCommand).toHaveBeenLastCalledWith({
			action: "transfer",
			path: "/work/app",
			from: "default",
			to: "p-work",
		});
		const messages = useToastStore.getState().toasts.map(toast => toast.message);
		expect(messages).toContain(translate("sidebar.profile.moved", { name: "app", profile: "Work" }));
		expect(messages).toContain(translate("sidebar.profile.sameName", { name: "app", profile: "Work" }));
	});

	it("moves from the profile that owned the project when it opened, though another window switched since", async () => {
		await render(<ProjectProfileDialog cwd="/work/app" name="app" onClose={() => {}} />);
		// Another window moved the project to Home and switched to Home: this dialog still names `default`, so the
		// core can refuse a move from a list that changed.
		core = {
			active: "p-home",
			profiles: [
				{ id: "default", name: "", createdAt: 1, projects: [] },
				{ id: "p-work", name: "Work", createdAt: 2, projects: ["/clients/app"] },
				{ id: "p-home", name: "Home", createdAt: 3, projects: ["/work/app"] },
			],
		};
		await act(async () => {
			for (const listener of changed) listener(core);
		});
		refuse = "profile_stale";
		const choice = document.querySelector('[data-choice="p-work"]');
		if (!choice) throw new Error("p-work missing");
		await act(async () => reactProps(choice).onClick?.({ preventDefault() {}, currentTarget: choice }));
		const form = document.querySelector("#project-profile-move");
		if (!form) throw new Error("form missing");
		await act(async () => reactProps(form).onSubmit({ preventDefault() {} }));
		await act(async () => {
			await Promise.resolve();
		});
		expect(profilesCommand).toHaveBeenLastCalledWith({
			action: "transfer",
			path: "/work/app",
			from: "default",
			to: "p-work",
		});
		expect(JSON.stringify(useToastStore.getState().toasts.at(-1))).toContain(translate("ipcError.profile_stale"));
	});

	it("reports a move another window already made as the core's refusal", async () => {
		refuse = "profile_stale";
		await moveTo("p-work");
		const last = useToastStore.getState().toasts.at(-1);
		expect(last?.title).toBe(translate("sidebar.profile.moveFailed"));
		expect(JSON.stringify(last)).toContain(translate("ipcError.profile_stale"));
	});
});
