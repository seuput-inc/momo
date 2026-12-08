/**
 * Settings › Projects & launch › Ephemeral VMs: the local-only cost line, recipes and the VMs they own with the steps
 * each allows, a project recipe that cannot run until its shown commands are approved, a destroy that is asked first
 * and names the VM it destroys, and a list that follows the core's push. The lifecycle, the fence and the trust check
 * themselves are the core's (`crates/services/src/vms/tests.rs`).
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { VmInstance, VmRecipe, VmsRequest, VmsState } from "../../../shared/ephemeral-vms";
import { I18nProvider, translate } from "../../lib/i18n";
import { useVms } from "../../stores/ephemeral-vms";
import { useToastStore } from "../../stores/toast";
import { EphemeralVmsSection, quoteArg } from "./EphemeralVmsSection";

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

function recipe(overrides: Partial<VmRecipe>): VmRecipe {
	return {
		id: "lima",
		name: "Lima dev",
		source: "user",
		commands: {
			create: ["limactl", "start", "--name={instance}"],
			destroy: ["limactl", "delete", "-f", "{instance}"],
			stop: ["limactl", "stop", "{instance}"],
			resume: ["limactl", "start", "{instance}"],
			status: ["vm-status", "{instance}"],
		},
		timeoutSecs: 600,
		maxInstances: 2,
		fingerprint: "f-lima",
		trusted: true,
		owned: 1,
		...overrides,
	};
}

function vm(overrides: Partial<VmInstance>): VmInstance {
	return {
		id: "vm-0000000000000001",
		recipe: "lima",
		status: "running",
		generation: 1,
		owned: true,
		handle: "h-1",
		orphan: false,
		createdAt: 1,
		updatedAt: 1,
		...overrides,
	};
}

let core: VmsState;
let refuse: string | null = null;
const listeners = new Set<(state: VmsState) => void>();
const command = vi.fn(async (request: VmsRequest) => {
	if (request.action === "list") return core;
	if (refuse) throw new Error(`[${refuse}] refused`);
	return { state: core };
});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: {
		vms: {
			command,
			onChanged: (callback: (state: VmsState) => void) => {
				listeners.add(callback);
				return () => listeners.delete(callback);
			},
		},
	},
});

const roots: Root[] = [];

async function mount(): Promise<void> {
	const root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<EphemeralVmsSection />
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

function labels(rowId: string): string[] {
	return Array.from(document.querySelectorAll(`#${rowId} button`)).map(button => button.textContent?.trim() ?? "");
}

function button(label: string, scope = "body"): HTMLButtonElement {
	const found = Array.from(document.querySelectorAll(`${scope} button`)).find(
		item => item.textContent?.trim() === label,
	) as HTMLButtonElement | undefined;
	if (!found) throw new Error(`${label} missing in ${scope}`);
	return found;
}

async function click(target: HTMLButtonElement): Promise<void> {
	await act(async () => reactProps(target).onClick({ preventDefault() {}, currentTarget: target }));
	await act(async () => {
		await Promise.resolve();
	});
}

const text = () => document.body.textContent ?? "";
const t = (key: string, params?: Record<string, string | number>) => translate(key, params);

beforeEach(() => {
	refuse = null;
	core = {
		recipes: [
			recipe({}),
			recipe({
				id: "repo-vm",
				name: "Project VM",
				source: "repo",
				origin: "/work/app",
				fingerprint: "f-repo",
				trusted: false,
				owned: 0,
				commands: { create: ["make", "vm NAME={instance}"], destroy: ["make", "clean-vm"] },
			}),
		],
		instances: [
			vm({}),
			vm({ id: "vm-0000000000000002", status: "creating", op: "create", generation: 1, handle: undefined }),
			vm({
				id: "vm-0000000000000003",
				status: "failed",
				owned: false,
				handle: undefined,
				error: "create exited with 3: provisioning broke",
			}),
		],
		owned: 2,
		maxOwned: 16,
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
	useVms.getState().reset();
	listeners.clear();
	vi.clearAllMocks();
});

describe("EphemeralVmsSection", () => {
	it("says the recipes are local and counts the VMs they own", async () => {
		await mount();
		expect(document.querySelector("[data-vms-cost-note]")?.textContent).toBe(t("settings.vms.costNote"));
		expect(text()).toContain(t("settings.vms.owned", { count: 2, max: 16 }));
		expect(text()).toContain("Lima dev");
		expect(text()).toContain(t("settings.vms.sourceRepo"));
		expect(command).toHaveBeenCalledWith({ action: "list" });
	});

	it("offers each VM only the steps its state and recipe allow", async () => {
		await mount();
		expect(labels("setting-vm-vm-0000000000000001")).toEqual([
			t("settings.vms.stop"),
			t("settings.vms.refresh"),
			t("settings.vms.destroy"),
		]);
		expect(labels("setting-vm-vm-0000000000000002")).toEqual([
			t("settings.vms.cancelCreate"),
			t("settings.vms.destroy"),
		]);
		expect(labels("setting-vm-vm-0000000000000003")).toEqual([t("settings.vms.dismiss")]);
		expect(document.querySelector("#setting-vm-vm-0000000000000003 [data-vm-error]")?.textContent).toBe(
			"create exited with 3: provisioning broke",
		);
		await click(button(t("settings.vms.cancelCreate"), "#setting-vm-vm-0000000000000002"));
		expect(command).toHaveBeenLastCalledWith({ action: "cancel", id: "vm-0000000000000002" });
	});

	it("never offers to run a project recipe before its shown commands are approved", async () => {
		await mount();
		expect(labels("setting-vm-recipe-repo-vm")).toEqual([t("settings.vms.review"), t("common.delete")]);
		expect(labels("setting-vm-recipe-lima")).toContain(t("settings.vms.create"));
		await click(button(t("settings.vms.review"), "#setting-vm-recipe-repo-vm"));
		const review = document.querySelector("[data-vm-review]")?.textContent ?? "";
		expect(review).toContain("/work/app");
		// The commands as the core will run them, each argument as typed back.
		expect(review).toContain("make 'vm NAME={instance}'");
		expect(review).toContain("make clean-vm");
		await click(button(t("settings.vms.approve")));
		expect(command).toHaveBeenLastCalledWith({ action: "approve", id: "repo-vm", fingerprint: "f-repo" });
	});

	it("destroys only after asking, naming the VM it destroys", async () => {
		await mount();
		await click(button(t("settings.vms.destroy"), "#setting-vm-vm-0000000000000001"));
		expect(command).not.toHaveBeenCalledWith(expect.objectContaining({ action: "destroy" }));
		expect(text()).toContain(t("settings.vms.destroyBody"));
		await click(button(t("settings.vms.destroyConfirm"), "[role=dialog]"));
		expect(command).toHaveBeenLastCalledWith({
			action: "destroy",
			id: "vm-0000000000000001",
			confirm: "vm-0000000000000001",
		});
	});

	it("shows a refusal by its code and follows the core's push", async () => {
		await mount();
		refuse = "vm_recipe_untrusted";
		await click(button(t("settings.vms.stop"), "#setting-vm-vm-0000000000000001"));
		expect(JSON.stringify(useToastStore.getState().toasts)).toContain(t("ipcError.vm_recipe_untrusted"));
		await act(async () => {
			for (const listener of listeners) listener({ ...core, instances: [], owned: 0 });
		});
		expect(document.querySelector("#setting-vm-vm-0000000000000001")).toBeNull();
		expect(text()).toContain(t("settings.vms.owned", { count: 0, max: 16 }));
	});

	it("types a recipe's arguments back so the core splits them the same way", () => {
		expect(quoteArg("limactl")).toBe("limactl");
		expect(quoteArg("a b")).toBe("'a b'");
		expect(quoteArg("C:\\My VMs\\")).toBe("'C:\\My VMs\\'");
		expect(quoteArg(`it's "x"`)).toBe(String.raw`"it's \"x\""`);
		expect(quoteArg("")).toBe("''");
	});
});
