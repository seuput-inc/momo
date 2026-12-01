/**
 * "Test a local build": a picked file goes to main as a path to inspect, each refusal reads its own sentence, a checked
 * build offers the switch, a staged one the restart, and the launch after a failed trial says the previous build came
 * back.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { LocalBuildRequest, LocalBuildState } from "../../../shared/ipc-types";
import { I18nProvider, translate } from "../../lib/i18n";
import { LocalBuildRow } from "./LocalBuildRow";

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

const requests: LocalBuildRequest[] = [];
let answers: Record<LocalBuildRequest["action"], LocalBuildState>;
let root: Root | null = null;

function click(label: string): Promise<void> {
	const target = [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === label);
	if (!target) throw new Error(`no button ${label}`);
	return act(async () => {
		target.dispatchEvent(new Event("click", { bubbles: true }));
	});
}

async function mount(): Promise<void> {
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<LocalBuildRow />
			</I18nProvider>,
		);
	});
}

const candidate = { version: "0.3.0", platform: "mac" as const, arch: "arm64", file: "momo-0.3.0-arm64.dmg" };

beforeEach(() => {
	requests.length = 0;
	answers = {
		state: { state: "none" },
		inspect: { state: "ready", candidate },
		switch: { state: "staged", candidate },
		cancel: { state: "none" },
	};
	Object.assign(window as unknown as Record<string, unknown>, {
		omp: {
			system: { showOpenDialog: () => Promise.resolve(["/Users/me/dist/momo-0.3.0-arm64.dmg"]) },
			updater: {
				localBuild: (request: LocalBuildRequest) => {
					requests.push(request);
					return Promise.resolve(answers[request.action]);
				},
			},
		},
	});
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
});

describe("LocalBuildRow", () => {
	it("inspects the picked file, then switches to it", async () => {
		await mount();
		await click(translate("updates.localBuild.pick"));
		expect(requests).toEqual([
			{ action: "state" },
			{ action: "inspect", path: "/Users/me/dist/momo-0.3.0-arm64.dmg" },
		]);
		expect(document.body.textContent).toContain("momo-0.3.0-arm64.dmg");
		await click(translate("updates.localBuild.switch"));
		expect(requests.at(-1)).toEqual({ action: "switch" });
		expect(document.querySelector("[data-local-build]")?.getAttribute("data-local-build")).toBe("staged");
		expect(document.body.textContent).toContain(translate("updates.localBuild.rollbackNote"));
		await click(translate("common.cancel"));
		expect(requests.at(-1)).toEqual({ action: "cancel" });
	});

	it("says why each refused build cannot be used", async () => {
		for (const [reason, key] of [
			["arch", "updates.localBuild.refused.arch"],
			["platform", "updates.localBuild.refused.platform"],
			["same-version", "updates.localBuild.refused.sameVersion"],
			["data-format", "updates.localBuild.refused.dataFormat"],
			["path", "updates.localBuild.refused.path"],
		] as const) {
			answers.inspect = { state: "refused", reason, detail: `why ${reason}` };
			await mount();
			await click(translate("updates.localBuild.pick"));
			expect(document.querySelector("[data-local-build-refused]")?.getAttribute("data-local-build-refused")).toBe(
				reason,
			);
			expect(document.body.textContent).toContain(translate(key));
			expect(document.body.textContent).toContain(`why ${reason}`);
			await act(async () => root?.unmount());
		}
	});

	it("reports a trial build that did not start", async () => {
		answers.state = { state: "none", last: { version: "0.3.0", result: "rolled back" } };
		await mount();
		expect(document.body.textContent).toContain(translate("updates.localBuild.lastRolledBack", { version: "0.3.0" }));
	});
});
