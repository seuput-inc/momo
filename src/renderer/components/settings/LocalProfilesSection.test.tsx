/**
 * Settings › General › Local profiles: add, rename, switch and delete (asked first, for good), and a list that
 * follows another window's change. The profile rules themselves are the core's (`crates/base/src/profiles/tests.rs`).
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProfilesRequest, ProfilesState } from "../../../shared/profiles";
import { I18nProvider, translate } from "../../lib/i18n";
import { useProfiles } from "../../stores/profiles";
import { useToastStore } from "../../stores/toast";
import { LocalProfilesSection } from "./LocalProfilesSection";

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

let core: ProfilesState;
let refuse: string | null = null;
const listeners = new Set<(state: ProfilesState) => void>();
const command = vi.fn(async (request: ProfilesRequest) => {
	if (request.action === "list") return core;
	if (refuse) throw new Error(`[${refuse}] refused`);
	if (request.action === "create")
		core = {
			...core,
			profiles: [...core.profiles, { id: "p-new", name: request.name, createdAt: 3, projects: [] }],
		};
	if (request.action === "switch") core = { ...core, active: request.id };
	if (request.action === "delete") core = { ...core, profiles: core.profiles.filter(p => p.id !== request.id) };
	return { state: core };
});
const profiles = {
	command,
	onChanged: (callback: (state: ProfilesState) => void) => {
		listeners.add(callback);
		return () => listeners.delete(callback);
	},
};
Object.assign(window as unknown as Record<string, unknown>, { omp: { profiles } });

const roots: Root[] = [];

async function mount(): Promise<void> {
	const root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<LocalProfilesSection />
			</I18nProvider>,
		);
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

function buttonIn(rowId: string, label: string): HTMLButtonElement {
	const button = Array.from(document.querySelectorAll(`#${rowId} button`)).find(
		item => item.textContent?.trim() === label,
	) as HTMLButtonElement | undefined;
	if (!button) throw new Error(`${label} missing in ${rowId}`);
	return button;
}

async function click(button: HTMLButtonElement): Promise<void> {
	await act(async () => reactProps(button).onClick({ preventDefault() {}, currentTarget: button }));
	await act(async () => {
		await Promise.resolve();
	});
}

const text = () => document.body.textContent ?? "";

beforeEach(() => {
	refuse = null;
	core = {
		active: "default",
		profiles: [
			{ id: "default", name: "", createdAt: 1, projects: ["/work/app"] },
			{ id: "p-work", name: "Work", createdAt: 2, projects: [] },
			{ id: "p-full", name: "Client", createdAt: 2, projects: ["/clients/app"] },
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
	useToastStore.setState({ toasts: [] });
	useProfiles.getState().reset();
	listeners.clear();
	vi.clearAllMocks();
});

describe("LocalProfilesSection", () => {
	it("lists the profiles, the default one by the page's word and the active one marked", async () => {
		await mount();
		expect(command).toHaveBeenCalledWith({ action: "list" });
		expect(text()).toContain(
			translate("settings.profiles.activeLabel", { name: translate("settings.profiles.default") }),
		);
		expect(text()).toContain("Work");
		expect(text()).toContain(translate("settings.profiles.projects", { count: 1 }));
		// The active and the default profile have no Switch or Delete.
		expect(() => buttonIn("setting-profile-default", translate("settings.profiles.switch"))).toThrow();
		expect(() => buttonIn("setting-profile-default", translate("common.delete"))).toThrow();
	});

	it("switches the profile in use", async () => {
		await mount();
		await click(buttonIn("setting-profile-p-work", translate("settings.profiles.switch")));
		expect(command).toHaveBeenLastCalledWith({ action: "switch", id: "p-work" });
		expect(text()).toContain(translate("settings.profiles.activeLabel", { name: "Work" }));
	});

	it("deletes only after the confirmation, naming the profile it deletes; one with projects cannot be deleted", async () => {
		await mount();
		// It says why (the kit's explained disabled state), and the kit drops its press.
		const full = buttonIn("setting-profile-p-full", translate("common.delete"));
		expect(full.getAttribute("aria-disabled")).toBe("true");
		expect(reactProps(full).onClick).toBeUndefined();
		await click(buttonIn("setting-profile-p-work", translate("common.delete")));
		expect(command).not.toHaveBeenCalledWith(expect.objectContaining({ action: "delete" }));
		expect(text()).toContain(translate("settings.profiles.deleteBody"));
		const confirm = Array.from(document.querySelectorAll("button")).filter(
			button => button.textContent?.trim() === translate("common.delete"),
		);
		await click(confirm.at(-1) as HTMLButtonElement);
		expect(command).toHaveBeenLastCalledWith({ action: "delete", id: "p-work", confirm: "p-work" });
		expect(document.querySelector("#setting-profile-p-work")).toBeNull();
	});

	it("follows a change another window made", async () => {
		await mount();
		await act(async () => {
			for (const listener of listeners)
				listener({
					active: "p-work",
					profiles: [
						{ id: "default", name: "", createdAt: 1, projects: [] },
						{ id: "p-work", name: "Work", createdAt: 2, projects: ["/work/app"] },
					],
				});
		});
		expect(text()).toContain(translate("settings.profiles.activeLabel", { name: "Work" }));
		expect(document.querySelector("#setting-profile-p-full")).toBeNull();
	});

	it("names a refusal by its code", async () => {
		await mount();
		refuse = "profile_not_empty";
		await click(buttonIn("setting-profile-p-work", translate("settings.profiles.switch")));
		const toasts = useToastStore.getState().toasts;
		expect(toasts.at(-1)?.title).toBe(translate("settings.profiles.failed"));
		expect(JSON.stringify(toasts.at(-1))).toContain(translate("ipcError.profile_not_empty"));
	});
});
