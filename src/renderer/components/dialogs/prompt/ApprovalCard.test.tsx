/**
 * The tool-approval card under stock's "Ask and remember" (`always-ask-cached`): every remembering answer stock offers
 * is a choice in stock's order with words that say what it remembers and for how long, and each sends stock's own
 * option. A plain prompt keeps Approve, the session option and Deny. Stock's shapes: src/main/tool-approval-stock.test.ts.
 */

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../../lib/i18n";
import { type ApprovalSelect, isApprovalRequest } from "../../../stores/extension-ui";
import { ApprovalCard, type ApprovalResponse } from "./ApprovalCard";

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
const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};

const roots: Root[] = [];

afterEach(async () => {
	for (const root of roots) await act(async () => root.unmount());
	roots.length = 0;
	setLanguageOverride(null);
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
});

function request(options: string[], title = "Allow tool: read\n~/project/src/notes.txt"): ApprovalSelect {
	return {
		type: "extension_ui_request",
		id: "a1",
		method: "select",
		title,
		options,
	};
}

async function mount(
	options: string[] | ApprovalSelect,
	title?: string,
): Promise<(response: ApprovalResponse) => void> {
	const onRespond = vi.fn<(response: ApprovalResponse) => void>();
	const host = document.createElement("div");
	document.body.appendChild(host);
	const root = createRoot(host as unknown as Element);
	roots.push(root);
	await act(async () => {
		root.render(
			<I18nProvider>
				<ApprovalCard
					arrivedAt={undefined}
					onRespond={onRespond}
					remaining={null}
					request={Array.isArray(options) ? request(options, title) : options}
				/>
			</I18nProvider>,
		);
	});
	return onRespond;
}

/** Each choice row: stock's option it sends and the words it shows. */
function rows(): { option: string | null; text: string }[] {
	return Array.from(document.body.querySelectorAll("[data-choice]")).map(row => ({
		option: row.getAttribute("data-choice"),
		text: row.textContent ?? "",
	}));
}

describe("ApprovalCard under Ask and remember", () => {
	it("lists the folder and file to remember for this session, then for every session, then once, session and Deny", async () => {
		const options = [
			"Approve Directory: ~/project/src",
			"Approve File",
			"Always Approve Directory: ~/project/src",
			"Always Approve File",
			"Approve Once",
			"Approve read for this session",
			"Deny",
		];
		const onRespond = await mount(options);
		const shown = rows();
		expect(shown.map(row => row.option)).toEqual(options);
		expect(shown.map(row => row.text)).toEqual([
			expect.stringContaining(translate("approval.grant.folder", { folder: "~/project/src" })),
			expect.stringContaining(translate("approval.grant.file")),
			expect.stringContaining(translate("approval.grant.folderAlways", { folder: "~/project/src" })),
			expect.stringContaining(translate("approval.grant.fileAlways")),
			expect.stringContaining(translate("approval.approveOnce")),
			expect.stringContaining(translate("approval.approveSession", { subject: "read" })),
			expect.stringContaining(translate("approval.deny")),
		]);

		await act(async () => {
			(document.body.querySelector('[data-choice="Always Approve File"]') as HTMLButtonElement | null)?.click();
		});
		expect(onRespond).toHaveBeenCalledWith({ value: "Always Approve File" });
	});

	it("keeps a plain prompt's Approve, which stock reads as this call only", async () => {
		const onRespond = await mount(["Approve", "Deny"]);
		expect(rows().map(row => row.option)).toEqual(["Approve", "Deny"]);
		expect(rows()[0]?.text).toContain(translate("approval.approve"));
		await act(async () => {
			(document.body.querySelector('[data-choice="Approve"]') as HTMLButtonElement | null)?.click();
		});
		expect(onRespond).toHaveBeenCalledWith({ value: "Approve" });
	});
});

/**
 * A CLI tab's held approval (Codex Ask on `app-server`): the core's lane raises it as this card, built by
 * `open_approval` in `native/momo/crates/agentctl/src/sidecar/agent_lane.rs`, whose test reads the same fixture.
 */
const CLI_CARD = JSON.parse(
	readFileSync(
		fileURLToPath(
			new URL(
				"../../../../../native/momo/crates/agentctl/src/sidecar/tests/agent-approval-card.json",
				import.meta.url,
			),
		),
		"utf8",
	),
) as ApprovalSelect;

describe("ApprovalCard for a CLI tab's approval", () => {
	it("shows the Codex reason once outside the collapsed command and preserves the decision", async () => {
		const reason = "Project rule\nNeeds a review";
		const command = "printf 'one\ntwo\nthree\nfour'\nin /repo";
		const onRespond = await mount({
			...request(["Approve", "Deny"], `Allow tool: command\n${command}\n${reason}`),
			codexApprovalReason: reason,
		});
		expect(document.body.querySelector("[data-approval-reason]")?.textContent).toContain(reason);
		expect(document.body.querySelector('[data-approval-args="clamped"]')?.textContent).toBe(command);
		expect(rows().map(row => row.option)).toEqual(["Approve", "Deny"]);
		expect(onRespond).not.toHaveBeenCalled();
		await act(async () => (document.body.querySelector('[data-choice="Deny"]') as HTMLButtonElement).click());
		expect(onRespond).toHaveBeenCalledWith({ value: "Deny" });
	});

	it.each([
		["ko", null, "구체적인 사유"],
		["en", "  ", "no specific reason"],
	] as const)("explains a missing Codex reason in %s without guessing the rule", async (lang, reason, text) => {
		await loadLocale(lang);
		setLanguageOverride(lang);
		await mount({
			...request(["Approve", "Deny"], "Allow tool: command\nrm -rf fixture"),
			codexApprovalReason: reason,
		});
		expect(document.body.querySelector("[data-approval-reason]")?.textContent).toContain(text);
		expect(document.body.querySelector("[data-approval-args]")?.textContent).toBe("rm -rf fixture");
	});

	it.each(["a2ui", "momo_a2ui", "mcp__momo__momo_a2ui"])(
		"shows momo_ui for %s and returns the host's original session option",
		async name => {
			const session = `Approve ${name} for this session`;
			const onRespond = await mount(["Approve", session, "Deny"], `Allow tool: ${name}\nShow a chart`);
			expect(document.body.textContent).not.toMatch(/a2ui/i);
			expect(document.body.textContent).toContain("Show a chart");
			expect(rows()[1]?.text).toContain(translate("approval.approveSession", { subject: "momo_ui" }));
			await act(async () => {
				(document.body.querySelector(`[data-choice="${session}"]`) as HTMLButtonElement | null)?.click();
			});
			expect(onRespond).toHaveBeenCalledWith({ value: session });
		},
	);

	it("is the approval card main routes as one and answers with the option the lane maps back", async () => {
		expect(isApprovalRequest(CLI_CARD)).toBe(true);
		const onRespond = await mount(CLI_CARD);
		expect(rows().map(row => row.option)).toEqual(["Approve", "Approve command for this session", "Deny"]);
		expect(rows()[1]?.text).toContain(translate("approval.approveSession", { subject: "command" }));
		expect(document.body.textContent).toContain("touch outside");
		expect(document.body.querySelector("[data-approval-reason]")).toBeNull();

		await act(async () => {
			(document.body.querySelector('[data-choice="Deny"]') as HTMLButtonElement | null)?.click();
		});
		expect(onRespond).toHaveBeenCalledWith({ value: "Deny" });
		await act(async () => {
			(
				document.body.querySelector('[data-choice="Approve command for this session"]') as HTMLButtonElement | null
			)?.click();
		});
		expect(onRespond).toHaveBeenLastCalledWith({ value: "Approve command for this session" });
	});
});

describe("ApprovalCard as Orca's approval card", () => {
	it("makes this call's approval the default answer, which the first Tab from the card reaches", async () => {
		await mount([
			"Approve Directory: ~/project/src",
			"Approve File",
			"Always Approve Directory: ~/project/src",
			"Always Approve File",
			"Approve Once",
			"Approve read for this session",
			"Deny",
		]);
		const answer = document.body.querySelector("[data-prompt-default]") as HTMLButtonElement | null;
		expect(answer?.getAttribute("data-choice")).toBe("Approve Once");
		expect(document.body.querySelectorAll("[data-prompt-default]")).toHaveLength(1);
		const focus = vi.fn();
		if (answer) answer.focus = focus;
		const card = document.body.querySelector("[data-prompt-card]") as HTMLElement | null;
		await act(async () => {
			const event = Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), { key: "Tab" });
			card?.dispatchEvent(event);
		});
		expect(focus).toHaveBeenCalledTimes(1);
	});

	it("shows the arguments three lines at a time, with Details to open the rest", async () => {
		await mount(["Approve", "Deny"], "Allow tool: bash\none\ntwo\nthree\nfour\nfive");
		const args = document.body.querySelector("[data-approval-args]");
		const details = document.body.querySelector("[data-approval-details]") as HTMLButtonElement | null;
		expect(args?.getAttribute("data-approval-args")).toBe("clamped");
		expect(details?.getAttribute("aria-expanded")).toBe("false");
		expect(details?.textContent).toContain(translate("approval.details"));
		await act(async () => details?.click());
		expect(args?.getAttribute("data-approval-args")).toBe("open");
		expect(details?.getAttribute("aria-expanded")).toBe("true");
	});

	it("draws no Details for arguments that fit their three lines", async () => {
		await mount(["Approve", "Deny"]);
		expect(document.body.querySelector("[data-approval-details]")).toBeNull();
	});
});
