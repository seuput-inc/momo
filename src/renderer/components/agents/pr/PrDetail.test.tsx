/**
 * PR Center detail (linkedom): the checks list follows GitHub's rollup row for row, including two checks that
 * share a name (one workflow's `check` job beside another's). An Actions run opens in place and reruns on GitHub only:
 * a Gitea or Forgejo run at the same `/actions/runs/<id>` path opens its own page and GitHub's API is never asked.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { GithubRequest, GithubResults } from "../../../../shared/github";
import type { RpcCommand, RpcPrDetail } from "../../../../shared/rpc-types";
import { I18nProvider, setLanguageOverride } from "../../../lib/i18n";
import { usePrCenterStore } from "../../../stores/pr-center";
import { PrDetail } from "./PrDetail";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

// react-dom must load after linkedom's globals above, so this import cannot be static.
const { createRoot } = await import("react-dom/client");

interface TestElement {
	textContent: string | null;
	remove: () => void;
}

const DETAIL: RpcPrDetail = {
	number: 7,
	title: "Add a thing",
	url: "https://github.com/o/r/pull/7",
	isDraft: false,
	authorLogin: "me",
	body: "",
	baseRefName: "main",
	headRefName: "feat/thing",
	mergeStateStatus: "CLEAN",
	state: "OPEN",
	additions: 1,
	deletions: 0,
	reviewDecision: null,
	files: [],
	checks: [],
};

let root: Root;
let container: TestElement;

function githubAnswer(request: GithubRequest): GithubResults[keyof GithubResults] | Record<string, never> {
	if (request.op === "pr_conversation") {
		return { id: "PR_7", bodyImages: {}, comments: [], reviews: [], threads: [], timeline: [] };
	}
	if (request.op === "pr_files_viewed") return { id: "PR_7", files: [] };
	if (request.op === "pr_stack" || request.op === "assignable") return [];
	return {};
}

function install(): void {
	(window as unknown as { omp: unknown }).omp = {
		rpc: {
			command: vi.fn(async (cmd: RpcCommand) => ({
				type: "response",
				command: cmd.type,
				success: true,
				data: cmd.type === "github" ? githubAnswer(cmd.request) : {},
			})),
		},
	};
}

async function mount(): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<PrDetail />
			</I18nProvider>,
		);
	});
}

const checkRows = () =>
	(Array.from(document.querySelectorAll("[data-pr-check]")) as unknown as TestElement[]).map(row => row.textContent);

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	usePrCenterStore.getState().reset();
	setLanguageOverride(null);
});

describe("PR detail checks", () => {
	it("lists each check of the rollup as it stands when two share a name", async () => {
		install();
		usePrCenterStore.setState({
			selected: 7,
			detail: {
				...DETAIL,
				checks: [
					{ name: "check", status: "COMPLETED", conclusion: "SUCCESS" },
					{ name: "build", status: "IN_PROGRESS", conclusion: null },
					{ name: "check", status: "IN_PROGRESS", conclusion: null },
				],
			},
		});
		await mount();
		expect(checkRows()).toEqual(["checkpassed", "buildrunning", "checkrunning"]);

		// The next read: the first workflow's run is gone from the rollup, the rest moved on.
		await act(async () =>
			usePrCenterStore.setState({
				detail: {
					...DETAIL,
					checks: [
						{ name: "build", status: "COMPLETED", conclusion: "SUCCESS" },
						{ name: "check", status: "COMPLETED", conclusion: "FAILURE" },
					],
				},
			}),
		);
		expect(checkRows()).toEqual(["buildpassed", "checkfailed"]);
	});

	it("names each state in the UI's language, and one GitHub adds later as GitHub spells it", async () => {
		install();
		setLanguageOverride("ko");
		usePrCenterStore.setState({
			selected: 7,
			detail: {
				...DETAIL,
				checks: [
					{ name: "a", status: "COMPLETED", conclusion: "TIMED_OUT" },
					{ name: "b", status: "IN_PROGRESS", conclusion: null },
					{ name: "c", status: "PENDING", conclusion: null },
					{ name: "d", status: "COMPLETED", conclusion: "BRAND_NEW_STATE" },
				],
			},
		});
		await mount();
		expect(checkRows()).toEqual(["a시간 초과", "b진행 중", "c보류 중", "dbrand new state"]);
	});

	it("opens and reruns an Actions run in place on GitHub only, never another host's at the same path", async () => {
		const buttons = () =>
			(Array.from(document.querySelectorAll("button")) as unknown as HTMLButtonElement[]).map(button => ({
				text: button.textContent ?? "",
				label: button.getAttribute("aria-label"),
				expands: button.hasAttribute("aria-expanded"),
			}));
		const failed = {
			name: "ci",
			status: "COMPLETED",
			conclusion: "FAILURE",
			url: "https://codeberg.org/o/r/actions/runs/5/jobs/0",
		};
		install();
		usePrCenterStore.setState({
			repo: { available: true, repo: "o/r", defaultBranch: "main", provider: "gitea" },
			selected: 7,
			detail: { ...DETAIL, url: "https://codeberg.org/o/r/pulls/7", checks: [failed] },
		});
		await mount();
		const hosted = buttons();
		expect(hosted.some(button => /Rerun/.test(button.text))).toBe(false);
		expect(hosted.some(button => button.expands)).toBe(false);
		expect(hosted.some(button => button.label === "Show the run of ci")).toBe(true);
		const command = (window as unknown as { omp: { rpc: { command: ReturnType<typeof vi.fn> } } }).omp.rpc.command;
		expect(command.mock.calls.some(([cmd]) => cmd.type === "github")).toBe(false);

		await act(async () => {
			root.unmount();
		});
		container.remove();
		usePrCenterStore.getState().reset();
		usePrCenterStore.setState({
			selected: 7,
			detail: { ...DETAIL, checks: [{ ...failed, url: "https://github.com/o/r/actions/runs/5/job/9" }] },
		});
		await mount();
		const own = buttons();
		expect(own.filter(button => /Rerun/.test(button.text)).map(button => button.text)).toEqual([
			"Rerun failed jobs",
			"Rerun all",
		]);
		expect(own.some(button => button.expands && button.text.includes("ci"))).toBe(true);
	});
});
