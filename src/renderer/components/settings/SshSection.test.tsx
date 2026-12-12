/**
 * Tests for the SSH hosts page: a saved host is hand-typed configuration, so
 * deleting it cannot be a single click, and the detail header's health dot must
 * tell "nobody has probed this" apart from "reachable".
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RpcResponse, RpcSshHostInfo, RpcSshHostsResult } from "../../../shared/rpc-types";
import { I18nProvider, translate } from "../../lib/i18n";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { SshSection } from "./SshSection";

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
(globalThis as Record<string, unknown>).requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

function host(overrides: Partial<RpcSshHostInfo> & { name: string }): RpcSshHostInfo {
	return { host: "build.example.com", port: 22, scope: "project", editable: true, source: "gui", ...overrides };
}

function hostsResult(hosts: RpcSshHostInfo[]): RpcSshHostsResult {
	return { openSshAvailable: true, hosts, warnings: [] };
}

function ok(command: string, data?: unknown): RpcResponse {
	return { type: "response", command, success: true, data };
}

const getSshHosts = vi.fn(
	async (): Promise<RpcResponse> => ok("get_ssh_hosts", hostsResult([host({ name: "builder" })])),
);
const sshManage = vi.fn(async (): Promise<RpcResponse> => ok("ssh_manage", { deleted: true }));
const sshTest = vi.fn(async (): Promise<RpcResponse> => ok("ssh_test", { name: "builder", ok: true }));

Object.assign(window as unknown as Record<string, unknown>, {
	omp: {
		rpc: {
			getSshHosts,
			sshManage,
			sshTest,
		},
		system: { showOpenDialog: vi.fn(async () => null) },
		sshTools: {
			agent: vi.fn(async () => ({ agent: "available", agentKeys: [], keyFiles: [], keygen: true })),
			command: vi.fn(async () => ({ forwards: [], watches: [], graceMs: 3_600_000 })),
			onState: () => () => {},
		},
	},
});

const roots: Root[] = [];

beforeEach(() => {
	useSessionStore.setState({ status: "ready" });
});

async function mount(): Promise<void> {
	const root = createRoot(document.body as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<SshSection />
			</I18nProvider>,
		);
	});
	await act(async () => {
		await Promise.resolve();
	});
	roots.push(root);
}

function buttons(): HTMLButtonElement[] {
	return Array.from(document.body.querySelectorAll("button")) as HTMLButtonElement[];
}

function buttonWithLabel(label: string): HTMLButtonElement | undefined {
	return buttons().find(button => (button.textContent ?? "").trim() === label);
}

function iconButton(label: string): HTMLButtonElement | undefined {
	return buttons().find(button => button.getAttribute("aria-label") === label);
}

function detailHeaderText(): string {
	return document.querySelector("aside")?.textContent ?? "";
}

afterEach(async () => {
	for (const root of roots) {
		await act(async () => {
			root.unmount();
		});
	}
	roots.length = 0;
	useTabsStore.getState().reset();
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useToastStore.setState({ toasts: [] });
	getSshHosts.mockReset();
	getSshHosts.mockResolvedValue(ok("get_ssh_hosts", hostsResult([host({ name: "builder" })])));
	sshManage.mockClear();
	sshTest.mockClear();
	useSessionStore.getState().reset();
});

describe("SshSection", () => {
	it("locks Add and discards the old tab's SSH draft and late test of a same-named host", async () => {
		const pendingTest = Promise.withResolvers<RpcResponse>();
		const pendingRead = Promise.withResolvers<RpcResponse>();
		sshTest.mockReturnValueOnce(pendingTest.promise);
		await mount();
		await act(async () => buttonWithLabel(translate("ssh.test"))!.click());
		expect(sshTest).toHaveBeenCalledTimes(1);
		getSshHosts.mockReturnValueOnce(pendingRead.promise);
		await act(async () => useTabsStore.setState({ activeTabId: "other" }));
		expect(buttonWithLabel(translate("ssh.add"))?.disabled).toBe(true);
		expect(document.querySelector("aside")).toBeNull();
		await act(async () =>
			pendingRead.resolve(ok("get_ssh_hosts", hostsResult([host({ name: "builder", host: "new.example.com" })]))),
		);
		await act(async () => pendingTest.resolve(ok("ssh_test", { name: "builder", ok: true })));
		expect(detailHeaderText()).toContain("new.example.com");
		expect(detailHeaderText()).toContain(translate("ssh.health.unknown"));
		expect(buttonWithLabel(translate("ssh.test"))?.disabled).toBe(false);
	});

	it("asks before deleting a saved host", async () => {
		await mount();

		await act(async () => {
			iconButton(translate("ssh.delete"))?.click();
		});

		expect(sshManage).not.toHaveBeenCalled();
		expect(document.body.textContent ?? "").toContain(translate("ssh.deleteTitle", { name: "builder" }));
	});

	it("removes the host once the confirmation is accepted", async () => {
		await mount();

		await act(async () => {
			iconButton(translate("ssh.delete"))?.click();
		});
		await act(async () => {
			buttonWithLabel(translate("common.delete"))?.click();
		});

		expect(sshManage).toHaveBeenCalledWith(expect.objectContaining({ action: "delete", name: "builder" }));
	});

	it("says a host nobody has probed is unchecked instead of showing it healthy", async () => {
		await mount();

		expect(detailHeaderText()).toContain(translate("ssh.health.unknown"));
		expect(detailHeaderText()).not.toContain(translate("ssh.health.healthy"));
		expect(detailHeaderText()).not.toContain(translate("ssh.connected"));
	});

	it("keeps a probed host healthy in the detail header", async () => {
		getSshHosts.mockResolvedValueOnce(ok("get_ssh_hosts", hostsResult([host({ name: "builder", os: "linux" })])));
		await mount();

		expect(detailHeaderText()).toContain(translate("ssh.health.healthy"));
	});

	it("with no hosts shows one empty state with the only Add action, and the editor only once adding", async () => {
		getSshHosts.mockResolvedValueOnce(ok("get_ssh_hosts", hostsResult([])));
		await mount();

		const addButtons = () => buttons().filter(button => (button.textContent ?? "").trim() === translate("ssh.add"));
		expect(document.body.textContent ?? "").toContain(translate("ssh.empty.title"));
		expect(addButtons()).toHaveLength(1);
		expect(document.querySelector("aside")).toBeNull();
		expect(buttonWithLabel(translate("ssh.save"))).toBeUndefined();
		expect(document.body.textContent ?? "").not.toContain(translate("ssh.ready.hosts", { count: 0 }));

		await act(async () => {
			addButtons()[0]?.click();
		});
		expect(detailHeaderText()).toContain(translate("ssh.newHost"));
		expect(buttonWithLabel(translate("ssh.save"))).toBeDefined();
	});

	it("after a failed test offers OpenSSH's log behind a toggle and a redacted diagnostics copy", async () => {
		sshTest.mockResolvedValueOnce(
			ok("ssh_test", {
				name: "builder",
				ok: false,
				checkedAt: "2026-10-15T00:00:00.000Z",
				error: "Permission denied (publickey).",
				log: "debug1: Connecting to build.example.com [203.0.113.7] port 22.",
			}),
		);
		await mount();

		await act(async () => {
			buttonWithLabel(translate("ssh.test"))?.click();
		});
		await act(async () => {
			await Promise.resolve();
		});

		const toggle = buttonWithLabel(translate("ssh.test.log"));
		expect(toggle?.getAttribute("aria-expanded")).toBe("false");
		expect(iconButton(translate("ssh.test.copyDiagnostics"))).toBeDefined();
		expect(document.querySelector("#ssh-test-log")).toBeNull();

		await act(async () => {
			toggle?.click();
		});
		expect(document.querySelector("#ssh-test-log")?.textContent).toContain("Connecting to build.example.com");
	});
});
