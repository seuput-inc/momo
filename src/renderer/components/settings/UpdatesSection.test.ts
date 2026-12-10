import { parseHTML } from "linkedom";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { RpcOmpUpdateResult } from "../../../shared/rpc-types";
import type { HostOmpCheck } from "./OmpUpdateRows";
import { UpdateFailureLines, UpdateProgress, updateOverviewState } from "./UpdatesSection";

const CURRENT_CORE: RpcOmpUpdateResult = {
	currentVersion: "17.2.10",
	latestVersion: "17.2.10",
	updateAvailable: false,
	checkedAt: "2026-08-10T00:00:00.000Z",
	distribution: "system",
	installStrategy: "omp-update",
};

const HOST = "dev-mini";
const hostCheck = (patch: Partial<HostOmpCheck> = {}): HostOmpCheck => ({
	device: HOST,
	checking: false,
	core: CURRENT_CORE,
	...patch,
});

describe("updates overview state", () => {
	it("does not claim the system is healthy before the app check and a running host check finish", () => {
		expect(updateOverviewState({ state: "idle" }, null)).toBe("checking");
		expect(updateOverviewState({ state: "checking" }, hostCheck())).toBe("checking");
		expect(
			updateOverviewState(
				{ state: "error", message: "stale" },
				hostCheck({ checking: true, error: { message: "stale" } }),
			),
		).toBe("checking");
	});

	it("surfaces updater and host omp failures instead of rendering up to date", () => {
		expect(updateOverviewState({ state: "error", message: "offline" }, null)).toBe("error");
		expect(
			updateOverviewState(
				{ state: "not-available", version: "0.7.1" },
				hostCheck({ core: undefined, error: { message: "offline" } }),
			),
		).toBe("error");
	});

	it("is healthy on this computer from the app alone: its omp has its own row, a tab without omp is no failure", () => {
		// The owner's report: "up to date" with a red "omp: omp isn't connected" on This computer.
		expect(updateOverviewState({ state: "not-available", version: "0.3.0" }, null)).toBe("healthy");
	});

	it("is no failure and no endless check while the shown host's tab is still starting", () => {
		expect(updateOverviewState({ state: "not-available", version: "0.3.0" }, hostCheck({ core: undefined }))).toBe(
			"healthy",
		);
	});

	it("reports attention when either deliverable has an update", () => {
		expect(updateOverviewState({ state: "available", version: "0.7.2", mode: "manual" }, null)).toBe("attention");
		expect(
			updateOverviewState(
				{ state: "not-available", version: "0.7.1" },
				hostCheck({ core: { ...CURRENT_CORE, latestVersion: "17.2.12", updateAvailable: true } }),
			),
		).toBe("attention");
	});

	it("asks for GitHub access instead of reporting healthy or failed", () => {
		expect(updateOverviewState({ state: "auth-required", reason: "missing" }, hostCheck())).toBe("attention");
	});

	it("reports healthy only after both checks explicitly succeed", () => {
		expect(updateOverviewState({ state: "not-available", version: "0.7.1" }, hostCheck())).toBe("healthy");
	});
});

describe("UpdateFailureLines", () => {
	it("reads the localized sentences as text and keeps only the raw causes in the code-styled detail", () => {
		const html = renderToStaticMarkup(
			createElement(UpdateFailureLines, {
				app: { state: "error", message: "Couldn't finish the update check.", detail: "net::ERR_TIMED_OUT" },
				core: { message: "Couldn't check omp.", cause: "omp update --check exited 1" },
			}),
		);
		const root = parseHTML(`<div id="root">${html}</div>`).document.getElementById("root");
		const details = [...(root?.querySelectorAll("[data-error-detail]") ?? [])].map(node => node.textContent);
		expect(details).toEqual(["net::ERR_TIMED_OUT", "omp update --check exited 1"]);
		expect(root?.textContent).toContain("Couldn't finish the update check.");
		expect(root?.textContent).toContain("omp: Couldn't check omp.");
	});

	it("names the host whose omp check failed, so the line never reads as this device's", () => {
		const html = renderToStaticMarkup(
			createElement(UpdateFailureLines, {
				app: null,
				core: { message: "Couldn't check omp." },
				coreLabel: "omp (Mac mini)",
			}),
		);
		expect(html).toContain("omp (Mac mini): Couldn&#x27;t check omp.");
	});
});

describe("UpdateProgress", () => {
	const bar = (props: { percent?: number; label: string }) =>
		parseHTML(
			`<div id="root">${renderToStaticMarkup(createElement(UpdateProgress, props))}</div>`,
		).document.querySelector('[role="progressbar"]');

	it("shows the app download as a determinate accent bar with its percent", () => {
		const node = bar({ percent: 42, label: "Downloading" });
		expect(node?.getAttribute("aria-valuenow")).toBe("0.42");
		expect(node?.getAttribute("aria-label")).toBe("Downloading");
		expect(node?.parentElement?.textContent).toContain("42%");
		expect(node?.innerHTML).toContain("var(--sc-accent)");
	});

	it("shows the omp update as an indeterminate bar that claims no fraction", () => {
		const node = bar({ label: "Updating omp" });
		expect(node?.hasAttribute("aria-valuenow")).toBe(false);
		expect(node?.querySelector(".omp-indeterminate-progress")).toBeTruthy();
	});
});
