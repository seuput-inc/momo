/**
 * Settings › Updates & about › CLI tools, a paired computer's omp line: that computer's omp is updated by its own
 * OmpUpdater (`hostOmpUpdate.now`), and its state (checking, updating, a failure) follows its pushes like this
 * computer's line, instead of a bare `omp update` run through the tab's RPC. The fresh check of the computer
 * Settings show (`check`) wins over what the updater last saw.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { IpcHostOmpUpdate } from "../../../shared/ipc-types";
import type { OmpUpdateState } from "../../../shared/omp-update";
import type { RpcOmpUpdateResult } from "../../../shared/rpc-types";
import { I18nProvider, translate } from "../../lib/i18n";
import { useToastStore } from "../../stores/toast";
import { HostOmpToolRow } from "./OmpUpdateRows";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

const CORE: RpcOmpUpdateResult = {
	currentVersion: "18.8.7",
	latestVersion: "18.9.0",
	updateAvailable: true,
	checkedAt: "2026-10-15T00:00:00.000Z",
	distribution: "system",
	installStrategy: "omp-update",
};

function hostState(patch: Partial<OmpUpdateState> = {}): OmpUpdateState {
	return {
		enabled: true,
		scheduled: true,
		phase: "idle",
		installed: "18.8.7",
		latest: "18.9.0",
		checkedAt: 1,
		updatedTo: null,
		failure: null,
		...patch,
	};
}

let current = hostState();
let listener: ((update: IpcHostOmpUpdate) => void) | null = null;
const hostOmpUpdate = {
	get: vi.fn(async (_device: string) => current),
	now: vi.fn(async (_device: string) => hostState({ phase: "checking" })),
	onState: vi.fn((callback: (update: IpcHostOmpUpdate) => void) => {
		listener = callback;
		return () => {
			listener = null;
		};
	}),
};
const probeHost = vi.fn(async () => ({ ompInstalled: true, clis: [] }));
const accountTarget = vi.fn(() => ({ accounts: { probeHost } }));
Object.assign(window as unknown as Record<string, unknown>, { omp: { hostOmpUpdate, accountTarget } });

let root: Root | null = null;
const onSettled = vi.fn();

async function mount(
	props: { core?: RpcOmpUpdateResult; coreError?: { message: string }; checking?: boolean } = { core: CORE },
): Promise<void> {
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<HostOmpToolRow
					check={{
						device: "dev-studio",
						checking: props.checking ?? false,
						core: props.core,
						error: props.coreError,
					}}
					deviceId="dev-studio"
					onSettled={onSettled}
				/>
			</I18nProvider>,
		);
	});
	await act(async () => {
		await Promise.resolve();
	});
}

async function push(device: string, state: OmpUpdateState): Promise<void> {
	await act(async () => {
		listener?.({ device, state });
	});
}

const statusText = () => document.body.querySelector("[data-testid='cli-tools-status-omp']")?.textContent;
const version = () => document.body.querySelector("[data-testid='cli-tools-version-omp']")?.textContent ?? "";
const updateButton = () =>
	document.body.querySelector("[data-testid='cli-tools-update-omp']") as HTMLButtonElement | null;
const nowIcon = () => document.body.querySelector("[data-testid='cli-tools-now-omp']") as HTMLButtonElement | null;
const heldNote = () => document.body.querySelector("[data-testid='omp-update-held']")?.textContent ?? undefined;

afterEach(async () => {
	await act(async () => {
		root?.unmount();
	});
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useToastStore.setState({ toasts: [] });
	hostOmpUpdate.get.mockClear();
	hostOmpUpdate.now.mockClear();
	onSettled.mockClear();
	probeHost.mockClear();
	accountTarget.mockClear();
	current = hostState();
});

describe("HostOmpToolRow", () => {
	it("says a host that runs only provider CLIs has no omp, with no update and no versions", async () => {
		probeHost.mockResolvedValueOnce({ ompInstalled: false, clis: [] });
		current = hostState({ installed: null, latest: null });
		await mount({
			core: { ...CORE, installed: false, currentVersion: "", latestVersion: "", updateAvailable: false },
		});
		expect(statusText()).toBe(translate("cliTools.phase.missing"));
		expect(document.body.querySelector("button")).toBeNull();
		expect(version()).toBe("");
	});

	it("keeps the host updater's installed version when a tab reports no omp runtime", async () => {
		current = hostState({ installed: "18.8.7", latest: "18.9.0" });
		await mount({
			core: { ...CORE, installed: false, currentVersion: "", latestVersion: "", updateAvailable: false },
		});
		expect(version()).toBe("v18.8.7");
		expect(statusText()).toBe(translate("cliTools.phase.update_available", { latest: "18.9.0" }));
		expect(updateButton()).not.toBeNull();
	});

	it("checks installation on the same host when its updater has no version", async () => {
		current = hostState({ installed: null, latest: null });
		await mount({ core: undefined });
		expect(accountTarget).toHaveBeenCalledWith("dev-studio");
		expect(probeHost).toHaveBeenCalledWith({ probeVersions: false });
		expect(statusText()).toBe(translate("cliTools.phase.idle"));
		expect(document.body.querySelector("[data-testid='cli-tools-source-omp']")?.textContent).toBe(
			translate("cliTools.source.system"),
		);
		await push("dev-studio", hostState({ installed: "19.4.1", latest: "19.4.1" }));
		expect(version()).toBe("v19.4.1");
		expect(statusText()).toBe(translate("cliTools.phase.up_to_date"));
	});

	it("waits for machine presence before calling an unversioned host with no tab runtime missing", async () => {
		const presence = Promise.withResolvers<{ ompInstalled: boolean; clis: never[] }>();
		probeHost.mockReturnValueOnce(presence.promise);
		current = hostState({ installed: null, latest: null });
		await mount({
			core: { ...CORE, installed: false, currentVersion: "", latestVersion: "", updateAvailable: false },
		});
		expect(statusText()).toBe(translate("cliTools.phase.idle"));
		await act(async () => presence.resolve({ ompInstalled: false, clis: [] }));
		expect(statusText()).toBe(translate("cliTools.phase.missing"));
	});

	it("keeps an install pushed while the initial read was in flight", async () => {
		const initial = Promise.withResolvers<OmpUpdateState>();
		hostOmpUpdate.get.mockReturnValueOnce(initial.promise);
		await mount({ core: undefined });
		await push("dev-studio", hostState({ installed: "19.4.1", latest: "19.4.1" }));
		await act(async () => initial.resolve(hostState({ installed: null, latest: null })));
		expect(version()).toBe("v19.4.1");
		expect(statusText()).toBe(translate("cliTools.phase.up_to_date"));
	});

	it("starts the update on the host's own OmpUpdater and follows its pushed state to the end", async () => {
		await mount();
		expect(hostOmpUpdate.get).toHaveBeenCalledWith("dev-studio");

		// One line: the mark, OMP, the version, the state and the one action.
		const row = document.body.querySelector("[data-cli-tools-row='omp']") as HTMLElement;
		expect(row.id).toBe("setting-cli-tools-omp-dev-studio");
		expect(row.children.length).toBe(1);
		expect(row.textContent).toContain("OMP");
		expect(version()).toBe("v18.8.7");
		expect(document.body.querySelector("[data-testid='cli-tools-version-omp']")?.className).toContain("tabular-nums");
		expect(statusText()).toBe(translate("cliTools.phase.update_available", { latest: "18.9.0" }));
		expect(updateButton()?.textContent).toBe(translate("cliTools.updateNow"));

		await act(async () => {
			updateButton()?.click();
		});
		expect(hostOmpUpdate.now).toHaveBeenCalledWith("dev-studio");
		// Checking: the button is gone and the busy icon stands in for it.
		expect(updateButton()).toBeNull();
		expect(nowIcon()?.disabled).toBe(true);
		expect(statusText()).toBe(translate("cliTools.phase.checking"));

		await push("dev-studio", hostState({ phase: "updating" }));
		expect(statusText()).toBe(translate("cliTools.phase.updating"));
		expect(onSettled).not.toHaveBeenCalled();

		// The host finished: the row re-reads `omp update --check` there and says what was installed.
		await push("dev-studio", hostState({ phase: "idle", installed: "18.9.0", updatedTo: "18.9.0" }));
		expect(onSettled).toHaveBeenCalledTimes(1);
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(
			translate("updates.core.updated", { version: "18.9.0" }),
		);
	});

	it("names the omp the host's Momo was tested with only while the host runs another", async () => {
		current = hostState({ installed: "18.22.0", tested: "18.22.0" });
		await mount();
		expect(document.body.querySelector("[data-testid='omp-tested']")).toBeNull();
		await push("dev-studio", hostState({ installed: "18.23.0", tested: "18.22.0" }));
		expect(document.body.querySelector("[data-testid='omp-tested']")?.textContent).toBe(
			translate("ompUpdate.tested", { version: "18.22.0" }),
		);
		// A plain fact stays on the line; it adds none.
		expect(document.body.querySelector("[data-cli-tools-row='omp']")?.children.length).toBe(1);
	});

	it("says which omp the host holds back and why, in place of the tested line", async () => {
		current = hostState({
			installed: "18.22.2",
			latest: "19.0.0",
			tested: "18.22.2",
			held: { version: "19.0.0", reason: "untested-major" },
		});
		await mount({ core: { ...CORE, currentVersion: "18.22.2", latestVersion: "19.0.0" } });
		expect(heldNote()).toBe(
			`${translate("ompUpdate.held.untested-major", { latest: "19.0.0", tested: "18.22.2" })} ${translate("ompUpdate.held.hintAnyway")}`,
		);
		expect(updateButton()).not.toBeNull();
		expect(document.body.querySelector("[data-testid='omp-tested']")).toBeNull();
	});

	it("says a newer minor of the tested major is untested, never another major, with the button it asks for", async () => {
		current = hostState({
			installed: "19.2.0",
			latest: "19.4.1",
			tested: "19.2.0",
			held: { version: "19.4.1", reason: "untested" },
		});
		await mount({ core: { ...CORE, currentVersion: "19.2.0", latestVersion: "19.4.1" } });
		expect(heldNote()).toBe(
			`${translate("ompUpdate.held.untested", { latest: "19.4.1", tested: "19.2.0" })} ${translate("ompUpdate.held.hintAnyway")}`,
		);
		expect(heldNote()).not.toContain("major");
		expect(updateButton()).not.toBeNull();
	});

	it("never says a new omp is out once the host's omp is the latest, even from a host that still reports a hold", async () => {
		// The owner's report: "current 19.4.1 · latest 19.4.1" beside "a new omp 19.4.1 is out … press the update
		// button", with no button and a "check failed" badge.
		current = hostState({
			installed: "19.2.0",
			latest: "19.4.1",
			tested: "19.2.0",
			held: { version: "19.4.1", reason: "untested-major" },
		});
		await mount({ core: { ...CORE, currentVersion: "19.4.1", latestVersion: "19.4.1", updateAvailable: false } });
		expect(heldNote()).toBeUndefined();
		expect(updateButton()).toBeNull();
		expect(statusText()).toBe(translate("cliTools.phase.up_to_date"));
		expect(document.body.textContent).not.toContain(translate("updates.checkFailed"));
		expect(document.body.textContent).not.toContain(translate("ompUpdate.held.hintAnyway"));
	});

	it("reads a Momo 0.3.0 host's stale hold against its own installed omp before its tab's check answers", async () => {
		// Rolling upgrade: the host still runs the Momo that keeps a hold after its omp reached that version.
		current = hostState({
			installed: "19.4.1",
			latest: "19.4.1",
			tested: "19.2.0",
			held: { version: "19.4.1", reason: "untested-major" },
		});
		await mount({ core: undefined });
		expect(heldNote()).toBeUndefined();
		expect(updateButton()).toBeNull();
		expect(statusText()).toBe(translate("cliTools.phase.up_to_date"));
		expect(version()).toBe("v19.4.1");
	});

	it("says a Momo 0.3.0 host's same-major hold as untested, not another major", async () => {
		// Rolling upgrade: that Momo sends `untested-major` for every untested release.
		current = hostState({
			installed: "19.2.0",
			latest: "19.4.1",
			tested: "19.2.0",
			held: { version: "19.4.1", reason: "untested-major" },
		});
		await mount({ core: { ...CORE, currentVersion: "19.2.0", latestVersion: "19.4.1" } });
		expect(heldNote()).toBe(
			`${translate("ompUpdate.held.untested", { latest: "19.4.1", tested: "19.2.0" })} ${translate("ompUpdate.held.hintAnyway")}`,
		);
		expect(heldNote()).not.toContain("major");
	});

	it("asks for no button the row does not show: a failed check keeps the reason alone", async () => {
		current = hostState({
			installed: "19.2.0",
			latest: "20.0.0",
			tested: "19.2.0",
			held: { version: "20.0.0", reason: "untested-major" },
		});
		await mount({ core: undefined, coreError: { message: "omp update --check exited 1" } });
		expect(statusText()).toBe(translate("updates.checkFailed"));
		expect(document.body.querySelector("button")).toBeNull();
		expect(heldNote()).toBe(translate("ompUpdate.held.untested-major", { latest: "20.0.0", tested: "19.2.0" }));
	});

	it("says what the host's updater saw while its tab still starts: no spinner without end, no failure", async () => {
		current = hostState({
			installed: "19.2.0",
			latest: "20.0.0",
			tested: "19.2.0",
			held: { version: "20.0.0", reason: "untested-major" },
		});
		await mount({ core: undefined });
		expect(version()).toBe("v19.2.0");
		expect(statusText()).toBe(translate("cliTools.phase.update_available", { latest: "20.0.0" }));
		expect(document.body.querySelector('[role="status"]')).toBeNull();
		expect(document.body.textContent).not.toContain(translate("updates.checkFailed"));
		expect(updateButton()).not.toBeNull();
		expect(heldNote()).toBe(
			`${translate("ompUpdate.held.untested-major", { latest: "20.0.0", tested: "19.2.0" })} ${translate("ompUpdate.held.hintAnyway")}`,
		);

		await push("dev-studio", hostState({ installed: "20.0.0", latest: "20.0.0", tested: "19.2.0", held: null }));
		expect(updateButton()).toBeNull();
		expect(heldNote()).toBeUndefined();
		expect(statusText()).toBe(translate("cliTools.phase.up_to_date"));
		// With nothing newer known the icon still asks that computer's updater for a pass.
		await act(async () => nowIcon()?.click());
		expect(hostOmpUpdate.now).toHaveBeenCalledWith("dev-studio");
	});

	it("shows why the host's update failed and does not toast a success", async () => {
		await mount();
		await push("dev-studio", hostState({ phase: "updating" }));
		await push("dev-studio", hostState({ failure: { reason: "install", detail: "bun install -g failed" } }));
		expect(onSettled).toHaveBeenCalledTimes(1);
		expect(document.body.textContent).toContain(translate("ompUpdate.failure.install", { latest: "18.9.0" }));
		expect(document.body.textContent).toContain("bun install -g failed");
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("picks up an update the host is already running, and ignores another device's pushes", async () => {
		current = hostState({ phase: "updating" });
		await mount();
		expect(updateButton()).toBeNull();
		expect(statusText()).toBe(translate("cliTools.phase.updating"));

		await push("someone-else", hostState());
		expect(statusText()).toBe(translate("cliTools.phase.updating"));
		expect(onSettled).not.toHaveBeenCalled();
	});

	it("toasts the reason when the host refuses to start", async () => {
		hostOmpUpdate.now.mockRejectedValueOnce(new Error("Error invoking remote method: [remote_offline] offline"));
		await mount();
		await act(async () => {
			updateButton()?.click();
		});
		await act(async () => {
			await Promise.resolve();
		});
		const toast = useToastStore.getState().toasts.at(-1);
		expect(toast?.title).toBe(translate("updates.core.updateFailed"));
		expect(JSON.stringify(toast)).toContain(translate("ipcError.remote_offline"));
	});

	it("reads only its own computer's check, and shows nothing for a computer that answers neither way", async () => {
		hostOmpUpdate.get.mockRejectedValueOnce(new Error("Unknown method host.ompUpdate.get"));
		root = createRoot(document.body as unknown as globalThis.Element);
		await act(async () => {
			root?.render(
				<I18nProvider>
					<HostOmpToolRow check={{ device: "someone-else", checking: false, core: CORE }} deviceId="dev-studio" />
				</I18nProvider>,
			);
		});
		await act(async () => {
			await Promise.resolve();
		});
		expect(document.body.querySelector("[data-cli-tools-row='omp']")).toBeNull();
	});
});
