import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, type Mock, vi } from "vitest";
import { a2uiMarkerForm } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import type { ExtensionUIRequest, ExtensionUIResponse, RpcResponseSuccess } from "../../../shared/rpc-types";
import { I18nProvider, translate } from "../../lib/i18n";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { awaitedInput, useExtensionUiStore } from "../../stores/extension-ui";
import { type SessionRuntime, SessionRuntimeProvider } from "../../stores/session-runtime-context";
import { useToastStore } from "../../stores/toast";
import { advance, flush, requestFrame, useTimeoutClock } from "../../test-support/clock";
import { ExtensionDialog } from "./ExtensionDialog";
import { AskDockSlot, BelowEditorDockSlot } from "./prompt/ask-dock";

beforeAll(() => preloadMarkdownPipeline());

const { document, window, Event, CustomEvent, HTMLElement, HTMLTextAreaElement, Node } =
	parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.CustomEvent = CustomEvent;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = requestFrame;
globals.CSS ??= { escape: (value: string) => value };

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};
// linkedom's textarea lacks `defaultValue` (per spec, its text content), which
// React writes the initial value through.
if (!("defaultValue" in HTMLTextAreaElement.prototype)) {
	Object.defineProperty(HTMLTextAreaElement.prototype, "defaultValue", {
		configurable: true,
		get(this: { textContent: string }) {
			return this.textContent;
		},
		set(this: { textContent: string }, value: string) {
			this.textContent = value;
		},
	});
}
// React snapshots `isInputEventSupported` at module load via `"oninput" in
// document`; without it, keys in a textarea take the IE propertychange polyfill.
Object.defineProperty(document, "oninput", { value: null, writable: true, configurable: true });

// Deferred until after the globals above: react-dom-client computes its DOM
// support flags (canUseDOM, isInputEventSupported) at evaluation time.
const { createRoot } = await import("react-dom/client");
// Warm lazy prompt chunks before exercising their synchronous keyboard contracts.
await Promise.all([
	import("./ExtensionDialogContent"),
	import("./prompt/PromptSurface"),
	import("./prompt/QuestionCard"),
	import("./MomoConfirm"),
]);

interface TestElement {
	textContent: string | null;
	remove(): void;
	dispatchEvent(event: object): boolean;
}

let container: TestElement;
let root: Root;
let respondExtensionUi: Mock<(response: ExtensionUIResponse, tabId?: string) => void>;
let submitWorkQuestion: typeof respondExtensionUi;
let openExternal: Mock<(url: string) => Promise<void>>;

async function mount({
	withComposerDock = false,
	runtime,
}: {
	withComposerDock?: boolean;
	runtime?: SessionRuntime;
} = {}): Promise<void> {
	respondExtensionUi = vi.fn();
	submitWorkQuestion = vi.fn();
	openExternal = vi.fn(async () => {});
	const ompWindow = window as unknown as {
		omp: {
			ui: { respondExtensionUi: typeof respondExtensionUi; submitWorkQuestion: typeof respondExtensionUi };
			system: { openExternal: typeof openExternal };
		};
	};
	ompWindow.omp = { ui: { respondExtensionUi, submitWorkQuestion }, system: { openExternal } };
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				{withComposerDock && <AskDockSlot />}
				{withComposerDock && <BelowEditorDockSlot />}
				{runtime ? (
					<SessionRuntimeProvider runtime={runtime}>
						<ExtensionDialog />
					</SessionRuntimeProvider>
				) : (
					<ExtensionDialog />
				)}
			</I18nProvider>,
		);
	});
}

async function push(...requests: ExtensionUIRequest[]): Promise<void> {
	await act(async () => {
		for (const request of requests) useExtensionUiStore.getState().pushRequest(request);
	});
	await flush();
}

function buttonWithText(text: string): TestElement | undefined {
	const buttons = Array.from(document.querySelectorAll("button")) as unknown as TestElement[];
	return buttons.find(button => button.textContent?.includes(text));
}

async function click(element: TestElement): Promise<void> {
	await act(async () => {
		element.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
	});
	await flush();
}

function showAskDialog(): void {
	useExtensionUiStore.getState().pushRequest({
		type: "extension_ui_request",
		id: "ask-1",
		method: "ask",
		questions: [
			{
				id: "deploy",
				question: "Where should this deploy?",
				options: [
					{ label: "Staging", description: "Safe environment" },
					{ label: "Production", preview: "Deploys to **all users**." },
				],
				recommended: 0,
			},
		],
	});
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	useExtensionUiStore.getState().clearAll();
	useToastStore.setState({ toasts: [] });
	vi.useRealTimers();
	vi.restoreAllMocks();
	document.title = "";
});

describe("ExtensionDialog select", () => {
	it("opens the requested card without answering it or the earlier card", async () => {
		await mount();
		await push(
			{ type: "extension_ui_request", id: "first", method: "confirm", title: "First?", message: "" },
			{ type: "extension_ui_request", id: "second", method: "confirm", title: "Second?", message: "" },
		);
		await act(async () => useExtensionUiStore.setState({ selectedRequestId: "second" }));
		expect(document.body.textContent).toContain("Second?");
		expect(document.body.textContent).not.toContain("First?");
		expect(useExtensionUiStore.getState().pendingRequests.map(request => request.id)).toEqual(["first", "second"]);
	});
	it("shows positional descriptions without including them in the returned choice", async () => {
		await mount();
		await act(async () => {
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "select-details",
				method: "select",
				title: "Choose a connection",
				options: ["API key", "Subscription"],
				optionDetails: [{}, { description: "Sign in with your existing subscription" }],
			});
		});
		const apiKey = buttonWithText("API key");
		const subscription = buttonWithText("Subscription");
		if (!apiKey || !subscription) throw new Error("missing connection choices");
		expect(apiKey.textContent).not.toContain("existing subscription");
		expect(subscription.textContent).toContain("Sign in with your existing subscription");
		await click(subscription);
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "select-details",
			value: "Subscription",
		});
	});

	it("keeps the card open and says why when main refuses the answer (a paired host's tab with its link down)", async () => {
		await mount();
		respondExtensionUi.mockRejectedValueOnce(new Error("[remote_offline] The device running this tab is offline"));
		await act(async () => {
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "approval-offline",
				method: "select",
				title: "Choose a connection",
				options: ["API key", "Subscription"],
			});
		});
		const choice = buttonWithText("API key");
		if (!choice) throw new Error("missing choice");
		await click(choice);

		expect(useExtensionUiStore.getState().pendingRequests.map(request => request.id)).toEqual(["approval-offline"]);
		expect(document.body.textContent).toContain("Choose a connection");
		expect(useToastStore.getState().toasts.at(-1)).toMatchObject({
			variant: "error",
			title: translate("extDialog.answerFailed"),
			message: translate("ipcError.remote_offline"),
		});

		// The link is back: the same click answers it and the card goes.
		const again = buttonWithText("API key");
		if (!again) throw new Error("card gone");
		await click(again);
		expect(respondExtensionUi).toHaveBeenCalledTimes(2);
		expect(useExtensionUiStore.getState().pendingRequests).toEqual([]);
	});
});

// React's value tracker ignores linkedom input events.
async function typeInto(field: HTMLInputElement | HTMLTextAreaElement, value: string) {
	field.value = value;
	const record: Record<string, unknown> = Object(field);
	const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
	const props = propsKey ? (record[propsKey] as { onChange?: (event: object) => void }) : undefined;
	await act(async () => props?.onChange?.({ target: field, currentTarget: field }));
}

describe("ExtensionDialog native RPC form", () => {
	const html = '<form><label>Count <input name="n" type="number" value="3" min="2"></label></form>';
	const question = {
		id: "field-0",
		question: "Count",
		options: [],
		formField: { custom: true, multiline: false, initialText: "3", checked: [] },
	};
	const ok = (data: unknown): RpcResponseSuccess => ({
		type: "response",
		command: "project_ask_form",
		success: true,
		data,
	});
	const submit = async () => {
		const form = document.querySelector("form");
		if (!form) throw new Error("missing form card");
		await act(async () => {
			form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
		});
	};

	it("uses the originating pane to project and validate, then sends data once with the stock id", async () => {
		const command = vi
			.fn<SessionRuntime["command"]>()
			.mockResolvedValueOnce(ok({ questions: [question] }))
			.mockResolvedValueOnce(ok({ index: 0, problem: "Must be at least 2" }))
			.mockResolvedValueOnce(ok({ data: { n: 3 } }));
		await mount({ runtime: { tabId: "paired-pane", command, stores: new Map() } });
		await push({ type: "extension_ui_request", method: "form", id: "native-1", html });
		const field = document.querySelector("input") as unknown as HTMLInputElement;
		expect(field.value).toBe("3");
		expect(command.mock.calls[0]?.[0]).toEqual({ type: "project_ask_form", html });
		await typeInto(field, "1");
		await submit();
		expect(document.querySelector('[role="alert"]')?.textContent).toBe("Must be at least 2");
		expect(respondExtensionUi).not.toHaveBeenCalled();
		await typeInto(field, "3");
		await submit();
		expect(command.mock.calls[2]?.[0]).toEqual({
			type: "project_ask_form",
			html,
			answers: [{ id: "field-0", selectedOptions: [], customInput: "3" }],
		});
		expect(respondExtensionUi).not.toHaveBeenCalled();
		expect(submitWorkQuestion).toHaveBeenCalledTimes(1);
		expect(submitWorkQuestion).toHaveBeenCalledWith(
			{ type: "extension_ui_response", id: "native-1", data: { n: 3 } },
			"paired-pane",
		);
	});

	it("keeps projected defaults and multiline edits through a validation error", async () => {
		const command = vi
			.fn<SessionRuntime["command"]>()
			.mockResolvedValueOnce(
				ok({
					questions: [
						{
							...question,
							question: "Details",
							multi: true,
							options: [{ label: "Unit" }],
							formField: { custom: true, multiline: true, initialText: "First", checked: ["Unit"] },
						},
					],
				}),
			)
			.mockResolvedValueOnce(ok({ index: 0, problem: "More detail" }));
		await mount({ runtime: { tabId: "paired-pane", command, stores: new Map() } });
		await push({ type: "extension_ui_request", method: "form", id: "notes", html });
		const field = document.querySelector("[data-ask-answer-field]") as unknown as HTMLTextAreaElement;
		expect(field.tagName).toBe("TEXTAREA");
		expect(field.value).toBe("First");
		expect(document.querySelector("[data-choice]")?.getAttribute("aria-checked")).toBe("true");
		await typeInto(field, "First\nSecond");
		await submit();
		expect(command.mock.calls[1]?.[0]).toEqual({
			type: "project_ask_form",
			html,
			answers: [{ id: "field-0", selectedOptions: ["Unit"], customInput: "First\nSecond" }],
		});
		expect(document.querySelector('[role="alert"]')?.textContent).toBe("More detail");
		expect(field.value).toBe("First\nSecond");
		expect(submitWorkQuestion).not.toHaveBeenCalled();
	});

	it("cancels instead of answering when validation finishes after the person dismisses the card", async () => {
		const pending = Promise.withResolvers<RpcResponseSuccess>();
		const command = vi
			.fn<SessionRuntime["command"]>()
			.mockResolvedValueOnce(ok({ questions: [question] }))
			.mockReturnValueOnce(pending.promise);
		await mount({ runtime: { tabId: "paired-pane", command, stores: new Map() } });
		await push({ type: "extension_ui_request", method: "form", id: "native-2", html });
		await submit();
		const cancel = buttonWithText(translate("extDialog.ask.chat"));
		if (!cancel) throw new Error("missing Chat instead");
		await click(cancel);
		await act(async () => pending.resolve(ok({ data: { n: 3 } })));
		expect(respondExtensionUi).toHaveBeenCalledTimes(1);
		expect(submitWorkQuestion).not.toHaveBeenCalled();
		expect(respondExtensionUi).toHaveBeenCalledWith(
			{ type: "extension_ui_response", id: "native-2", cancelled: true },
			"paired-pane",
		);
	});

	it("returns stock's timeout marker rather than claiming a default was chosen", async () => {
		const command = vi.fn<SessionRuntime["command"]>().mockResolvedValue(ok({ questions: [question] }));
		await mount({ runtime: { tabId: "paired-pane", command, stores: new Map() } });
		await push({ type: "extension_ui_request", method: "form", id: "expired", html, timeout: 0 });
		expect(respondExtensionUi).toHaveBeenCalledTimes(1);
		expect(respondExtensionUi).toHaveBeenCalledWith(
			{ type: "extension_ui_response", id: "expired", cancelled: true, timedOut: true },
			"paired-pane",
		);
	});
});

describe("ExtensionDialog a2ui form", () => {
	it("shows where to answer instead of an ask card, and Skip cancels the stock form", async () => {
		// The row is the A2UI chunk's, loaded lazily: loaded here first, as the call's card in the chat has by then.
		await import("../tools/renderers/A2uiRenderer");
		const command = vi.fn<SessionRuntime["command"]>();
		await mount({ runtime: { tabId: "pane", command, stores: new Map() } });
		await push({ type: "extension_ui_request", method: "form", id: "a2ui-1", html: a2uiMarkerForm("call_7") });
		for (let tries = 0; tries < 50 && !document.querySelector("[data-a2ui-waiting]"); tries++) await flush();
		expect(document.querySelector('[data-a2ui-waiting="call_7"]')).not.toBeNull();
		expect(document.body.textContent).toContain(translate("a2ui.waiting"));
		// Nothing is projected: the card in the chat draws the surface, not the form's one text box.
		expect(command).not.toHaveBeenCalled();
		expect(document.querySelector("textarea")).toBeNull();
		const skip = document.querySelector("[data-a2ui-dock-skip]") as unknown as TestElement | null;
		if (!skip) throw new Error("missing Skip");
		await click(skip);
		expect(respondExtensionUi).toHaveBeenCalledWith(
			{ type: "extension_ui_response", id: "a2ui-1", cancelled: true },
			"pane",
		);
	});
});

describe("ExtensionDialog ask", () => {
	it("answers one entry per question and renders the selected option preview", async () => {
		await mount();
		await act(async () => showAskDialog());

		const production = buttonWithText("Production");
		if (!production) throw new Error("missing Production option");
		await click(production);
		expect(document.body.textContent).toContain("Deploys to all users.");

		const form = document.querySelector("form") as unknown as TestElement | null;
		if (!form) throw new Error("missing ask form");
		await act(async () => {
			form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
		});
		await flush();

		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "ask-1",
			answers: [{ id: "deploy", selectedOptions: ["Production"], customInput: undefined }],
		});
	});

	it("shows an ask form's pictures and paragraph above the question before anything is picked", async () => {
		await mount();
		const readImage = vi.fn(async (path: string) => ({
			ok: true,
			dataUrl: `data:image/png;base64,${btoa(path)}`,
			mime: "image/png",
			size: 8,
		}));
		Object.assign((window as unknown as { omp: object }).omp, { fs: { readImage } });
		await push({
			type: "extension_ui_request",
			id: "ask-pictures",
			method: "ask",
			questions: [
				{
					id: "field-0",
					question: "Which logo should ship?",
					options: [{ label: "A" }, { label: "B" }],
					context:
						"Three logo drafts\\:\n\n![A\\: round](</shots/a.png>)\n![B\\: square](<data:image/png;base64,AAAA>)",
				},
			],
		});
		await flush();

		const card = document.querySelector("[data-ask-context]");
		expect(card?.textContent).toContain("Three logo drafts:");
		const pictures = Array.from(document.querySelectorAll("[data-ask-context] [data-figure-row] img")).map(img =>
			img.getAttribute("alt"),
		);
		expect(pictures).toEqual(["A: round", "B: square"]);
		expect(readImage).toHaveBeenCalledWith("/shots/a.png", undefined, true);
		expect(respondExtensionUi).not.toHaveBeenCalled();
	});

	it("shows parenthesized prose in an ask card's paragraph as written, not as math", async () => {
		await mount();
		await push({
			type: "extension_ui_request",
			id: "ask-parens",
			method: "ask",
			questions: [
				{
					id: "next",
					question: "What next?",
					options: [{ label: "Continue" }, { label: "Stop" }],
					context: String.raw`Queue \(HWP 편집 보류, SeuOffice 0.125.4 검증 포함\) after \(rust\-gate\-retry 11\-22 종료\); area \(\pi r^2\).`,
				},
			],
		});
		await flush();

		const card = document.querySelector("[data-ask-context]");
		expect(card?.textContent).toContain(
			"Queue (HWP 편집 보류, SeuOffice 0.125.4 검증 포함) after (rust-gate-retry 11-22 종료);",
		);
		expect(Array.from(document.querySelectorAll("[data-ask-context] annotation"), node => node.textContent)).toEqual([
			String.raw`\pi r^2`,
		]);
	});

	it("restores picks and free text across steps without auto-advancing on restore", async () => {
		useTimeoutClock();
		await mount({ withComposerDock: true });
		await push({
			type: "extension_ui_request",
			id: "restore",
			method: "ask",
			questions: [
				{
					id: "one",
					question: "Environment",
					options: Array.from({ length: 16 }, (_, i) => ({ label: `Region ${i}` })),
				},
				{ id: "two", question: "Checks", multi: true, options: [{ label: "Unit" }, { label: "Build" }] },
			],
		});
		const rows = () => document.querySelectorAll("[data-a2ui-choices] [data-choice]");
		expect(rows()).toHaveLength(16);
		await click(rows()[15] as unknown as TestElement);
		await advance(210);
		await click(rows()[0] as unknown as TestElement);
		const field = () => document.querySelector("[data-ask-answer-field]") as unknown as HTMLInputElement;
		await typeInto(field(), "Manual");
		await press(rows()[0], "ArrowLeft");
		await advance(210);
		expect(rows()[15]?.getAttribute("aria-checked")).toBe("true");
		await press(rows()[15], "ArrowRight");
		expect(field().value).toBe("Manual");
		expect(rows()[0]?.getAttribute("aria-checked")).toBe("true");
		await press(dockedCard(), "Enter", { metaKey: true });
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "restore",
			answers: [
				{ id: "one", selectedOptions: ["Region 15"] },
				{ id: "two", selectedOptions: ["Unit"], customInput: "Manual" },
			],
		});
	});

	it("reports the chat redirect as a cancel (stock ask has no chat answer)", async () => {
		await mount();
		await act(async () => showAskDialog());

		const chat = buttonWithText("Chat about this");
		if (!chat) throw new Error("missing Chat about this button");
		await click(chat);

		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "ask-1",
			cancelled: true,
		});
	});

	it("docks above the composer as a non-modal card: no scrim, no dialog role, Escape cancels", async () => {
		await mount({ withComposerDock: true });
		await act(async () => showAskDialog());

		const dock = document.querySelector(".omp-ask-dock");
		const card = dock?.querySelector("[data-chat-card-frame]");
		if (!card) throw new Error("ask card not rendered inside the composer dock");
		expect(card.querySelector("form")).not.toBeNull();
		expect(document.querySelector(".omp-dialog-overlay")).toBeNull();
		expect(document.querySelector('[role="dialog"]')).toBeNull();

		const keydown = new Event("keydown", { bubbles: true, cancelable: true });
		Object.assign(keydown, { key: "Escape" });
		await act(async () => {
			(card as unknown as TestElement).dispatchEvent(keydown);
		});
		await flush();

		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "ask-1",
			cancelled: true,
		});
	});

	it("walks one question at a time: picking moves on, digits pick, the last step submits every answer", async () => {
		useTimeoutClock();
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "ask-steps",
				method: "ask",
				questions: [
					{
						id: "env",
						header: "Target",
						question: "Where should this deploy?",
						options: [{ label: "Staging" }, { label: "Production" }],
					},
					{ id: "tests", question: "Run the tests first?", options: [{ label: "Yes" }, { label: "No" }] },
				],
			}),
		);
		const card = () => document.querySelector("[data-prompt-card]") as unknown as TestElement & Element;
		// Only the current question is on screen.
		expect(card().textContent).toContain("Where should this deploy?");
		expect(card().textContent).not.toContain("Run the tests first?");
		expect(buttonWithText("Submit")).toBeUndefined();
		// The card is titled by the current question's header and named as a question waiting for an answer; the step
		// chip says the header too, the body does not repeat it.
		expect(card().getAttribute("aria-label")).toBe(
			translate("extDialog.ask.regionStep", { title: "Target", step: 1, total: 2 }),
		);
		expect(card().querySelector("[data-ask-step-counter]")?.textContent).toBe(
			translate("extDialog.ask.stepOf", { step: 1, total: 2 }),
		);
		expect(
			(
				card()
					.querySelector("form")
					?.textContent?.match(/Target/g) ?? []
			).length,
		).toBe(1);

		// The current step is the one tab stop of the step chips; the arrows move between questions.
		const chips = () => Array.from(card().querySelectorAll("[data-ask-step]"));
		expect(chips().map(chip => chip.getAttribute("tabindex"))).toEqual(["0", "-1"]);
		const arrow = async (key: string) => {
			const event = new Event("keydown", { bubbles: true, cancelable: true });
			Object.assign(event, { key });
			await act(async () => {
				(chips()[0] as unknown as TestElement).dispatchEvent(event);
			});
		};
		const focused: unknown[] = [];
		const focus = vi
			.spyOn(HTMLElement.prototype as unknown as { focus(): void }, "focus")
			.mockImplementation(function (this: unknown) {
				focused.push(this);
			});
		await arrow("ArrowRight");
		await flush();
		expect(card().textContent).toContain("Run the tests first?");
		expect(chips().map(chip => chip.getAttribute("tabindex"))).toEqual(["-1", "0"]);
		// Focus ends on the step the arrow picked, not on the new question's first option.
		expect(focused.at(-1)).toBe(chips()[1]);
		focus.mockRestore();
		await arrow("Home");
		expect(card().textContent).toContain("Where should this deploy?");

		const production = buttonWithText("Production");
		if (!production) throw new Error("missing Production option");
		await click(production);
		// The pick shows as chosen first, then the card moves on (Orca's auto-advance).
		await advance(260);
		expect(card().textContent).toContain("Run the tests first?");
		expect(card().querySelector('[data-ask-step="0"] svg')).not.toBeNull();
		// The check mark is decorative: the chip's words say the step is answered.
		expect(card().querySelector('[data-ask-step="0"] .sr-only')?.textContent).toBe(
			`, ${translate("extDialog.ask.stepAnswered")}`,
		);
		expect(card().querySelector('[data-ask-step="1"] .sr-only')).toBeNull();

		// "2" picks the second option of the current question.
		const two = new Event("keydown", { bubbles: true, cancelable: true });
		Object.assign(two, { key: "2" });
		await act(async () => {
			card().dispatchEvent(two);
		});
		await flush();
		expect(respondExtensionUi).not.toHaveBeenCalled();

		const submit = buttonWithText("Submit");
		if (!submit) throw new Error("the last step offers Submit");
		const form = card().querySelector("form") as unknown as TestElement;
		await act(async () => {
			form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
		});
		await flush();
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "ask-steps",
			answers: [
				{ id: "env", selectedOptions: ["Production"], customInput: undefined },
				{ id: "tests", selectedOptions: ["No"], customInput: undefined },
			],
		});
	});

	it("counts its steps, a digit on a middle question moves on, and a multi-select stays put until Next", async () => {
		useTimeoutClock();
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "ask-three",
				method: "ask",
				questions: [
					{
						id: "env",
						question: "Where should this deploy?",
						options: [{ label: "Staging" }, { label: "Production" }],
					},
					{
						id: "checks",
						question: "Which checks should run first?",
						multi: true,
						options: [{ label: "Unit tests" }, { label: "E2E" }, { label: "Lint" }],
					},
					{ id: "notify", question: "Tell the team when it lands?", options: [{ label: "Yes" }, { label: "No" }] },
				],
			}),
		);
		const card = () => document.querySelector("[data-prompt-card]") as unknown as TestElement & Element;
		const press = async (key: string) => {
			const event = new Event("keydown", { bubbles: true, cancelable: true });
			Object.assign(event, { key });
			await act(async () => {
				card().dispatchEvent(event);
			});
			await flush();
		};
		// A question without a header titles the card by its question, which the body then does not draw again.
		expect(card().getAttribute("aria-label")).toBe(
			translate("extDialog.ask.regionStep", { title: "Where should this deploy?", step: 1, total: 3 }),
		);
		expect(card().textContent?.match(/Where should this deploy\?/g)).toHaveLength(1);
		await press("2");
		await advance(260);
		expect(card().textContent).toContain("Which checks should run first?");
		expect(card().getAttribute("aria-label")).toBe(
			translate("extDialog.ask.regionStep", { title: "Which checks should run first?", step: 2, total: 3 }),
		);
		// The step it left was answered: the header shows ✓ only for the step on screen, which is not yet.
		expect(card().querySelector("[data-ask-step-counter]")?.textContent).toBe(
			translate("extDialog.ask.stepOf", { step: 2, total: 3 }),
		);
		expect(card().querySelector("[data-ask-step-answered]")).toBeNull();
		await press("1");
		await press("3");
		expect(card().textContent).toContain("Which checks should run first?");
		expect(card().querySelector("[data-ask-step-answered]")).not.toBeNull();
		// Next is the form's submit button on a step that is not the last (linkedom does not submit on click).
		expect(buttonWithText(translate("extDialog.ask.next"))).toBeDefined();
		const submitStep = async () => {
			const form = card().querySelector("form") as unknown as TestElement;
			await act(async () => {
				form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
			});
			await flush();
		};
		await submitStep();
		expect(card().textContent).toContain("Tell the team when it lands?");
		await press("1");
		await submitStep();
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "ask-three",
			answers: [
				{ id: "env", selectedOptions: ["Production"], customInput: undefined },
				{ id: "checks", selectedOptions: ["Unit tests", "Lint"], customInput: undefined },
				{ id: "notify", selectedOptions: ["Yes"], customInput: undefined },
			],
		});
	});

	it("walks options and the answer field with ↑/↓ and steps questions with ←/→, as Orca's question keys do", async () => {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "ask-keys",
				method: "ask",
				questions: [
					{
						id: "env",
						question: "Where should this deploy?",
						options: [{ label: "Staging" }, { label: "Production" }],
					},
					{ id: "notify", question: "Tell the team when it lands?", options: [{ label: "Yes" }, { label: "No" }] },
				],
			}),
		);
		const card = () => document.querySelector("[data-prompt-card]") as unknown as TestElement & Element;
		const rows = () => Array.from(card().querySelectorAll("[data-choice]")) as unknown as (TestElement & Element)[];
		const field = () => card().querySelector("[data-ask-answer-field]") as unknown as TestElement & Element;
		const watch = (element: TestElement & Element) => {
			const focus = vi.fn();
			(element as unknown as { focus: () => void }).focus = focus;
			return focus;
		};
		expect(await press(rows()[0] as object, "ArrowRight")).toBe(true);
		expect(card().textContent).toContain("Tell the team when it lands?");
		expect(await press(rows()[1] as object, "ArrowLeft")).toBe(true);
		expect(card().textContent).toContain("Where should this deploy?");
		// The first question has nothing before it: ← stays and leaves the key alone.
		expect(await press(rows()[0] as object, "ArrowLeft")).toBe(false);

		const answer = watch(field());
		expect(await press(rows()[1] as object, "ArrowDown")).toBe(true);
		expect(answer).toHaveBeenCalledTimes(1);
		const last = watch(rows()[1] as TestElement & Element);
		expect(await press(field() as object, "ArrowUp")).toBe(true);
		expect(last).toHaveBeenCalledTimes(1);
		const first = watch(rows()[0] as TestElement & Element);
		expect(await press(field() as object, "ArrowDown")).toBe(true);
		expect(first).toHaveBeenCalledTimes(1);
	});

	it("titles a header-less question by its first line and draws the lines after it once", async () => {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "ask-long",
				method: "ask",
				questions: [
					{
						id: "env",
						question: "Where should this deploy?\nStaging resets every night; production needs a sign-off.",
						options: [{ label: "Staging" }, { label: "Production" }],
					},
				],
			}),
		);
		const card = dockedCard() as TestElement & Element;
		expect(card.getAttribute("aria-label")).toBe(
			translate("extDialog.ask.region", { title: "Where should this deploy?" }),
		);
		expect(card.textContent?.match(/Where should this deploy\?/g)).toHaveLength(1);
		expect(card.textContent?.match(/production needs a sign-off/g)).toHaveLength(1);
	});

	it.each([
		{
			name: "a single-select pick",
			multi: false,
			pick: "Production",
			custom: "",
			expected: { selectedOptions: [], customInput: "Production (note: after the freeze)" },
		},
		{
			name: "a multi-select pick",
			multi: true,
			pick: "Production",
			custom: "",
			expected: { selectedOptions: ["Production"], customInput: "(note: after the freeze)" },
		},
		{
			name: "a custom answer",
			multi: false,
			pick: null,
			custom: "Canary",
			expected: { selectedOptions: [], customInput: "Canary (note: after the freeze)" },
		},
	])(
		"folds the note into customInput for $name, the only free text the wire carries",
		async ({ multi, pick, custom, expected }) => {
			await mount({ withComposerDock: true });
			await push({
				type: "extension_ui_request",
				id: "ask-note",
				method: "ask",
				questions: [
					{ id: "env", question: "Where?", multi, options: [{ label: "Staging" }, { label: "Production" }] },
				],
			});
			const card = dockedCard() as TestElement & Element;
			if (pick) {
				const option = buttonWithText(pick);
				if (!option) throw new Error(`missing ${pick}`);
				await click(option);
			}
			if (custom) {
				const customField = card.querySelector(
					'input[aria-label="Custom answer (optional)"]',
				) as unknown as HTMLInputElement | null;
				if (!customField) throw new Error("missing custom field");
				await typeInto(customField, custom);
			}
			const addNote = buttonWithText("Add a note");
			if (!addNote) throw new Error("missing Add a note");
			await click(addNote);
			const noteField = card.querySelector(
				'input[aria-label="Add a note (optional)"]',
			) as unknown as HTMLInputElement | null;
			if (!noteField) throw new Error("missing note field");
			await typeInto(noteField, "after the freeze");
			const form = card.querySelector("form") as unknown as TestElement;
			await act(async () => {
				form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
			});
			await flush();
			expect(respondExtensionUi).toHaveBeenCalledWith({
				type: "extension_ui_response",
				id: "ask-note",
				answers: [{ id: "env", ...expected }],
			});
		},
	);

	it("keeps Submit off until a lone single-choice question is answered (stock aborts the turn on an empty answer)", async () => {
		await mount({ withComposerDock: true });
		await push({
			type: "extension_ui_request",
			id: "ask-empty",
			method: "ask",
			questions: [{ id: "env", question: "Where?", options: [{ label: "Staging" }, { label: "Production" }] }],
		});
		const card = dockedCard() as TestElement & Element;
		const submit = buttonWithText("Submit") as unknown as HTMLButtonElement | undefined;
		expect(submit?.disabled).toBe(true);
		const form = card.querySelector("form") as unknown as TestElement;
		await act(async () => {
			form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
		});
		await flush();
		expect(respondExtensionUi).not.toHaveBeenCalled();
		const staging = buttonWithText("Staging");
		if (!staging) throw new Error("missing Staging");
		await click(staging);
		expect((buttonWithText("Submit") as unknown as HTMLButtonElement | undefined)?.disabled).toBe(false);
	});
});

describe("ExtensionDialog docked prompts", () => {
	const host = (payload: unknown) => ({
		type: "extension_ui_request" as const,
		id: "host",
		method: "confirm" as const,
		title: "[Momo] Review this action",
		message: JSON.stringify(payload),
	});
	const reply = {
		kind: "routineReply",
		routine: "Daily digest",
		recipient: "Discord · room 123",
		scope: "once",
		body: "Hello [team](https://example.org)\n<details>  **exact**  ",
	};

	it("asks for exactly one external message, keeping the recipient and complete text literal", async () => {
		await mount({ withComposerDock: true });
		await push(host(reply));
		const card = document.querySelector(".omp-ask-dock [data-momo-confirm='routineReply']");
		expect(card?.textContent).toContain(reply.routine);
		expect(card?.textContent).toContain(reply.recipient);
		expect(card?.querySelector("pre")?.textContent).toBe(reply.body);
		expect(card?.querySelector("a")).toBeNull();
		expect(card?.textContent).toContain("approval for each reply");
		expect(card?.textContent).toContain("duplicates");
		const send = buttonWithText("Send once");
		if (!send) throw new Error("missing one-time approval");
		await click(send);
		expect(respondExtensionUi).toHaveBeenCalledExactlyOnceWith({
			type: "extension_ui_response",
			id: "host",
			confirmed: true,
		});
		expect(submitWorkQuestion).not.toHaveBeenCalled();
	});

	it("never approves an unknown outbound scope by click or keyboard", async () => {
		await mount();
		await push(host({ ...reply, scope: "forever" }));
		expect(document.body.textContent).toContain("Cannot verify");
		expect(buttonWithText("Send once")).toBeUndefined();
		expect(buttonWithText("Approve")).toBeUndefined();
		await press(document.querySelector("[data-prompt-card]")!, "1");
		expect(respondExtensionUi).not.toHaveBeenCalled();
	});

	it("shows the reviewed skill, scope, scan finding, source and original confirmation", async () => {
		await mount();
		const message = "This can change the project.";
		await push(
			host({
				momoInstall: {
					kind: "skill",
					name: "daily-summary",
					scope: "project",
					source: "./daily-summary",
					review: {
						risk: "warning",
						findings: [{ line: 8, rule: "network", risk: "warning", text: "Downloads a file" }],
					},
				},
				message,
			}),
		);
		const card = document.querySelector("[data-momo-confirm='skill']");
		for (const line of [
			"daily-summary",
			"This project",
			"./daily-summary",
			"Security scan",
			"Warning",
			"Downloads a file",
			message,
		])
			expect(card?.textContent).toContain(line);
		expect(card?.textContent).not.toContain("momoInstall");
		const deny = buttonWithText("Deny");
		if (!deny) throw new Error("missing deny");
		await click(deny);
		expect(respondExtensionUi).toHaveBeenCalledExactlyOnceWith({
			type: "extension_ui_response",
			id: "host",
			confirmed: false,
		});
	});

	it.each(["mcp", "oauth"])("keeps the host's %s permission text and never assumes a clean scan", async kind => {
		await mount();
		await push(
			host({
				momoInstall: { kind, name: "docs", scope: "user", transport: "http" },
				message: "Allows remote requests",
			}),
		);
		const card = document.querySelector(`[data-momo-confirm='${kind}']`);
		expect(card?.textContent).toContain("docs");
		expect(card?.textContent).toContain("Allows remote requests");
		expect(card?.textContent).not.toContain("Passed");
		if (kind === "mcp") expect(card?.textContent).toContain("No security scan result");
	});

	it.each([undefined, { risk: "danger", findings: [] }])(
		"blocks skill installs without a usable scan",
		async review => {
			await mount();
			await push(
				host({ momoInstall: { kind: "skill", name: "docs", scope: "project", review }, message: "Install?" }),
			);
			expect(document.body.textContent).toContain("Cannot verify");
			expect(buttonWithText("Install")).toBeUndefined();
		},
	);

	it("ignores structured message fields on an ordinary extension prompt", async () => {
		await mount();
		await push({ ...host(reply), title: "Other extension" });
		expect(document.querySelector("[data-momo-confirm]")).toBeNull();
		expect(document.body.textContent).toContain(JSON.stringify(reply));
	});

	it("shows a confirm above the composer with numbered choices; 1 approves", async () => {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "confirm-1",
				method: "confirm",
				title: "Deploy to staging?",
				message: "The agent wants to run the deploy script.",
			}),
		);
		const card = document.querySelector(".omp-ask-dock [data-prompt-card]") as unknown as TestElement | null;
		if (!card) throw new Error("confirm is not docked above the composer");
		expect(document.querySelector(".omp-dialog-overlay")).toBeNull();
		const one = new Event("keydown", { bubbles: true, cancelable: true });
		Object.assign(one, { key: "1" });
		await act(async () => {
			card.dispatchEvent(one);
		});
		await flush();
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "confirm-1",
			confirmed: true,
		});
	});

	it("wraps focus over confirm actions, ignores composing keys and sends false on Deny", async () => {
		await mount();
		await push({
			type: "extension_ui_request",
			method: "confirm",
			id: "confirm-actions",
			title: "Continue?",
			message: "",
		});
		const choices = document.querySelectorAll('[data-a2ui-surface="confirm"] [data-a2ui-action]');
		expect(choices).toHaveLength(2);
		const deny = choices[1] as unknown as HTMLButtonElement;
		const focus = vi.spyOn(deny, "focus");
		expect(await press(choices[0], "ArrowUp", { isComposing: true })).toBe(false);
		expect(focus).not.toHaveBeenCalled();
		expect(await press(choices[0], "ArrowUp")).toBe(true);
		expect(focus).toHaveBeenCalledOnce();
		await click(deny);
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "confirm-actions",
			confirmed: false,
		});
	});

	it("offers a visible Cancel on a confirm", async () => {
		await mount({ withComposerDock: true });
		await push({
			type: "extension_ui_request",
			id: "confirm-cancel",
			method: "confirm",
			title: "Deploy to staging?",
			message: "",
		});
		const cancel = buttonWithText("Cancel");
		if (!cancel) throw new Error("confirm has no visible Cancel");
		await click(cancel);
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "confirm-cancel",
			cancelled: true,
		});
	});

	it("shows one prompt at a time with a +N waiting badge, then the next one", async () => {
		await mount({ withComposerDock: true });
		await push(
			{ type: "extension_ui_request", id: "c1", method: "confirm", title: "First?", message: "" },
			{ type: "extension_ui_request", id: "c2", method: "confirm", title: "Second?", message: "" },
			{ type: "extension_ui_request", id: "s1", method: "setStatus", statusKey: "k", statusText: "busy" },
			{ type: "extension_ui_request", id: "c3", method: "confirm", title: "Third?", message: "" },
		);
		expect(document.querySelectorAll("[data-prompt-card]")).toHaveLength(1);
		expect(dockedCard().textContent).toContain("First?");
		expect(document.querySelector("[data-prompt-waiting]")?.textContent).toBe("+2 waiting");
		await press(dockedCard(), "1");
		expect(dockedCard().textContent).toContain("Second?");
		expect(document.querySelector("[data-prompt-waiting]")?.textContent).toBe("+1 waiting");
		await press(dockedCard(), "2");
		expect(dockedCard().textContent).toContain("Third?");
		expect(document.querySelector("[data-prompt-waiting]")).toBeNull();
	});

	it("counts a queued request's timeout from its arrival, like stock's timer", async () => {
		vi.useFakeTimers({ toFake: ["Date"] });
		vi.setSystemTime(new Date("2026-10-14T12:00:00Z"));
		await mount({ withComposerDock: true });
		await push(
			{ type: "extension_ui_request", id: "first", method: "confirm", title: "First?", message: "" },
			{
				type: "extension_ui_request",
				id: "queued",
				method: "confirm",
				title: "Queued?",
				message: "",
				timeout: 10_000,
			},
		);
		vi.setSystemTime(new Date("2026-10-14T12:00:04Z"));
		await press(dockedCard(), "1");
		expect(dockedCard().textContent).toContain("Queued?");
		expect(document.querySelector("[data-prompt-countdown]")?.textContent).toBe("auto-dismiss in 6s");
	});

	it("shows an approval's countdown and how long the agent has waited on it", async () => {
		vi.useFakeTimers({ toFake: ["Date"] });
		vi.setSystemTime(new Date("2026-10-14T12:00:00Z"));
		// Arrived while the tab was in the background: the card shows up 12 s later.
		useExtensionUiStore.getState().pushRequest({
			type: "extension_ui_request",
			id: "approval-timed",
			method: "select",
			title: "Allow tool: bash\nls",
			options: ["Approve", "Deny"],
			timeout: 30_000,
		});
		vi.setSystemTime(new Date("2026-10-14T12:00:12Z"));
		await mount({ withComposerDock: true });
		expect(document.querySelector("[data-prompt-countdown]")?.textContent).toBe("auto-dismiss in 18s");
		expect(document.querySelector("[data-approval-waited]")?.textContent).toBe("Waiting 12s");
	});

	it("keeps the full approval operation visible, never focuses Approve, and Escape denies", async () => {
		await mount({ withComposerDock: true });
		const operation = `${"x".repeat(2200)}\ncritical final argument`;
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "approval",
				method: "select",
				title: `Allow tool: bash\n${operation}`,
				options: ["Approve", "Deny"],
			}),
		);
		const card = document.querySelector(".omp-ask-dock [data-prompt-card]") as unknown as TestElement | null;
		if (!card) throw new Error("approval is not docked above the composer");
		expect(document.querySelector("pre")?.textContent).toBe(operation);
		expect(document.querySelector("[data-a2ui-surface]")).toBeNull();
		expect((document.activeElement as unknown as TestElement | null)?.textContent ?? "").not.toBe("Approve");
		const escapeKey = new Event("keydown", { bubbles: true, cancelable: true });
		Object.assign(escapeKey, { key: "Escape" });
		await act(async () => {
			card.dispatchEvent(escapeKey);
		});
		await flush();
		expect(respondExtensionUi).toHaveBeenCalledWith({ type: "extension_ui_response", id: "approval", value: "Deny" });
	});

	it("draws stock's approval with the session option as the approval card and sends the option chosen", async () => {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "approval",
				method: "select",
				title: "Allow tool: bash\nls -la",
				options: ["Approve", "Approve bash for this session", "Deny"],
			}),
		);
		expect(awaitedInput(useExtensionUiStore.getState())).toBe("approval");
		const rows = [...document.querySelectorAll(".omp-ask-dock [data-prompt-card] [data-choice]")] as unknown as Array<
			TestElement & { getAttribute(name: string): string | null; click(): void }
		>;
		expect(rows.map(row => row.getAttribute("data-choice"))).toEqual([
			"Approve",
			"Approve bash for this session",
			"Deny",
		]);
		expect(rows[1]?.textContent).toContain(translate("approval.approveSession", { subject: "bash" }));
		await act(async () => {
			rows[1]?.click();
		});
		await flush();
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "approval",
			value: "Approve bash for this session",
		});
	});

	it("shows an approval card immediately", async () => {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "shown",
				method: "select",
				title: "Allow tool: bash\nls",
				options: ["Approve", "Deny"],
			}),
		);
		expect(document.querySelector("[data-prompt-card]")).not.toBeNull();
	});
});

/** Fires a keydown with optional modifiers on `target`, the way the browser would. */
async function press(
	target: object,
	key: string,
	modifiers: { metaKey?: boolean; ctrlKey?: boolean; isComposing?: boolean } = {},
): Promise<boolean> {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.assign(event, { key, metaKey: false, ctrlKey: false, altKey: false, ...modifiers });
	await act(async () => {
		(target as TestElement).dispatchEvent(event);
	});
	await flush();
	return event.defaultPrevented;
}

function dockedCard(): TestElement {
	const card = document.querySelector(".omp-ask-dock [data-prompt-card]") as unknown as TestElement | null;
	if (!card) throw new Error("prompt is not docked above the composer");
	return card;
}

it("submits a selected ask answer with Command+Enter from the card", async () => {
	await mount({ withComposerDock: true });
	await act(async () => showAskDialog());
	const card = dockedCard();
	expect(document.querySelector("[data-prompt-confirm-hint]")?.textContent).toContain("submit");
	await press(card, "1");
	await press(card, "Enter", { metaKey: true });
	expect(document.querySelector("[data-prompt-card]")).toBeNull();
});

describe("ExtensionDialog input", () => {
	async function showInput(): Promise<HTMLInputElement> {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "input-1",
				method: "input",
				title: "Branch name",
				placeholder: "feature/…",
			}),
		);
		await flush();
		const field = document.querySelector(".omp-ask-dock [data-prompt-card] input") as unknown as HTMLInputElement;
		if (!field) throw new Error("missing input field");
		return field;
	}

	it("keeps composition in the A2UI field and closes once if another device answered", async () => {
		const field = await showInput();
		expect(field.closest('[data-a2ui-surface="input"]')).not.toBeNull();
		await typeInto(field, "한글");
		await press(field, "Enter", { isComposing: true });
		await press(field, "Escape", { isComposing: true });
		expect(respondExtensionUi).not.toHaveBeenCalled();
		respondExtensionUi.mockRejectedValueOnce(new Error("[already_answered] closed"));
		await click(buttonWithText("Submit") as TestElement);
		expect(respondExtensionUi).toHaveBeenCalledWith({ type: "extension_ui_response", id: "input-1", value: "한글" });
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("extDialog.answeredElsewhere"));
		expect(useExtensionUiStore.getState().pendingRequests).toEqual([]);
	});

	it("docks without a scrim, keeps focus off the buttons, and Enter submits the typed value", async () => {
		const field = await showInput();
		expect(document.querySelector(".omp-dialog-overlay")).toBeNull();
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		expect(document.activeElement?.tagName).not.toBe("BUTTON");
		field.value = "feature/docked";
		// Digits type into the field; they never pick anything here.
		await press(field, "1");
		expect(respondExtensionUi).not.toHaveBeenCalled();
		await press(field, "Enter");
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "input-1",
			value: "feature/docked",
		});
	});

	it("Escape cancels", async () => {
		const field = await showInput();
		await press(field, "Escape");
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "input-1",
			cancelled: true,
		});
	});
});

describe("ExtensionDialog editor", () => {
	async function showEditor(): Promise<HTMLTextAreaElement> {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "editor-1",
				method: "editor",
				title: "Commit message",
				prefill: "fix: docked prompts",
			}),
		);
		await flush();
		const field = document.querySelector(
			".omp-ask-dock [data-prompt-card] textarea",
		) as unknown as HTMLTextAreaElement;
		if (!field) throw new Error("missing editor textarea");
		return field;
	}

	it("prefills, keeps plain Enter and digits in the text, and Cmd+Enter submits", async () => {
		const field = await showEditor();
		expect(field.value).toBe("fix: docked prompts");
		expect(dockedCard().textContent).toContain("Submit");
		expect(document.querySelector(".omp-ask-dock [data-prompt-card] kbd")).not.toBeNull();
		field.value = "fix: docked prompts\n\nbody";
		expect(await press(field, "Enter")).toBe(false);
		expect(await press(field, "2")).toBe(false);
		expect(respondExtensionUi).not.toHaveBeenCalled();
		await press(field, "Enter", { metaKey: true });
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "editor-1",
			value: "fix: docked prompts\n\nbody",
		});
	});

	it("Ctrl+Enter submits too", async () => {
		const field = await showEditor();
		await press(field, "Enter", { ctrlKey: true });
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "editor-1",
			value: "fix: docked prompts",
		});
	});

	it("Escape cancels", async () => {
		const field = await showEditor();
		await press(field, "Escape");
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "editor-1",
			cancelled: true,
		});
	});

	it("with promptStyle, Enter submits and Shift+Enter keeps the newline, like stock's prompt editor", async () => {
		await mount({ withComposerDock: true });
		await push({
			type: "extension_ui_request",
			id: "editor-prompt",
			method: "editor",
			title: "Goal objective",
			promptStyle: true,
		});
		const field = document.querySelector(
			".omp-ask-dock [data-prompt-card] textarea",
		) as unknown as HTMLTextAreaElement;
		field.value = "ship it";
		const shiftEnter = new Event("keydown", { bubbles: true, cancelable: true });
		Object.assign(shiftEnter, { key: "Enter", shiftKey: true, metaKey: false, ctrlKey: false, altKey: false });
		await act(async () => {
			(field as unknown as TestElement).dispatchEvent(shiftEnter);
		});
		expect(shiftEnter.defaultPrevented).toBe(false);
		expect(respondExtensionUi).not.toHaveBeenCalled();
		expect(Array.from(document.querySelectorAll("kbd")).map(kbd => kbd.textContent)).toContain("↵");
		await press(field, "Enter");
		expect(respondExtensionUi).toHaveBeenCalledWith({
			type: "extension_ui_response",
			id: "editor-prompt",
			value: "ship it",
		});
	});
});

describe("ExtensionDialog open_url", () => {
	async function showOpenUrl(): Promise<TestElement> {
		await mount({ withComposerDock: true });
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "url-1",
				method: "open_url",
				url: "https://example.com/login",
				launchUrl: "https://example.com/login?launch=1",
				instructions: "Sign in, then come back.",
			}),
		);
		await flush();
		return dockedCard();
	}

	it("shows the URL plainly and 1 opens it, answering done", async () => {
		const card = await showOpenUrl();
		expect(card.textContent).toContain("https://example.com/login?launch=1");
		expect(card.textContent).toContain("Sign in, then come back.");
		expect(document.activeElement?.tagName).not.toBe("BUTTON");
		await press(card, "1");
		expect(openExternal).toHaveBeenCalledWith("https://example.com/login?launch=1");
		expect(respondExtensionUi).toHaveBeenCalledWith({ type: "extension_ui_response", id: "url-1", value: "done" });
	});

	it("2 cancels without opening anything", async () => {
		const card = await showOpenUrl();
		await press(card, "2");
		expect(openExternal).not.toHaveBeenCalled();
		expect(respondExtensionUi).toHaveBeenCalledWith({ type: "extension_ui_response", id: "url-1", cancelled: true });
	});

	it("Escape cancels", async () => {
		const card = await showOpenUrl();
		await press(card, "Escape");
		expect(openExternal).not.toHaveBeenCalled();
		expect(respondExtensionUi).toHaveBeenCalledWith({ type: "extension_ui_response", id: "url-1", cancelled: true });
	});
});

describe("ExtensionDialog non-dialog mutations", () => {
	it("shows extension status under the input box, key-sorted on one line, without control codes", async () => {
		await mount({ withComposerDock: true });
		await push(
			{
				type: "extension_ui_request",
				id: "status-ansi",
				method: "setStatus",
				statusKey: "mode",
				statusText: "\x1b[38;5;39m✓\x1b[39m \x1b[1m128 tests\x1b[0m",
			},
			{
				type: "extension_ui_request",
				id: "status-a",
				method: "setStatus",
				statusKey: "a-index",
				statusText: "Indexer\nready",
			},
		);
		const line = document.querySelector(".omp-below-editor-dock [data-extension-status]");
		expect(line?.textContent).toBe("Indexer ready·✓ 128 tests");
		expect(document.querySelector(".omp-ask-dock")?.textContent).toBe("");

		await push({ type: "extension_ui_request", id: "status-clear", method: "setStatus", statusKey: "a-index" });
		expect(document.querySelector("[data-extension-status]")?.textContent).toBe("✓ 128 tests");
	});

	it("hides Ponytail mode badges without leaving a row or hiding other extension statuses", async () => {
		await mount({ withComposerDock: true });
		await push(
			{
				type: "extension_ui_request",
				id: "badge",
				method: "setStatus",
				statusKey: "mode",
				statusText: "\x1b[38;5;39m○\x1b[39m 🐴 \x1b[1mponytail:\x1b[0m ⚡ FULL",
			},
			{
				type: "extension_ui_request",
				id: "level",
				method: "setStatus",
				statusKey: "ponytail",
				statusText: "⚡ LITE",
			},
		);
		expect(document.querySelector("[data-extension-status]")).toBeNull();

		await push({
			type: "extension_ui_request",
			id: "index",
			method: "setStatus",
			statusKey: "index",
			statusText: "Indexer ready",
		});
		expect(document.querySelector("[data-extension-status]")?.textContent).toBe("Indexer ready");
	});

	it("places widgets above or under the input box by their placement", async () => {
		await mount({ withComposerDock: true });
		await push(
			{
				type: "extension_ui_request",
				id: "widget-ansi",
				method: "setWidget",
				widgetKey: "progress",
				widgetLines: ["\x1b[32mPASS\x1b[0m"],
			},
			{
				type: "extension_ui_request",
				id: "widget-below",
				method: "setWidget",
				widgetKey: "hints",
				widgetLines: ["below the editor"],
				widgetPlacement: "belowEditor",
			},
		);
		const above = document.querySelector(".omp-ask-dock")?.textContent ?? "";
		const below = document.querySelector(".omp-below-editor-dock")?.textContent ?? "";
		expect(above).toContain("PASS");
		expect(above).not.toContain("[32m");
		expect(above).not.toContain("below the editor");
		expect(below).toContain("below the editor");
	});

	it("keeps an error notification until it is dismissed; other notices expire", async () => {
		await mount();
		await push(
			{ type: "extension_ui_request", id: "n-err", method: "notify", message: "Index failed", notifyType: "error" },
			{ type: "extension_ui_request", id: "n-info", method: "notify", message: "Indexed", notifyType: "info" },
		);
		const toasts = useToastStore.getState().toasts;
		expect(toasts.find(toast => toast.message === "Index failed")?.expiresAt).toBe(Number.POSITIVE_INFINITY);
		expect(Number.isFinite(toasts.find(toast => toast.message === "Indexed")?.expiresAt)).toBe(true);
	});

	it("leaves a sign-in's own requests to the inline login panel; warnings still toast", async () => {
		useExtensionUiStore.getState().beginInlineLogin();
		try {
			await mount();
			await push(
				{
					type: "extension_ui_request",
					id: "p-1",
					method: "notify",
					message: "Waiting for browser…",
					notifyType: "info",
				},
				{
					type: "extension_ui_request",
					id: "p-2",
					method: "notify",
					message: "Slow network",
					notifyType: "warning",
				},
				{
					type: "extension_ui_request",
					id: "p-3",
					method: "input",
					title: "Paste the authorization code (or full redirect URL):",
					timeout: 600_000,
				},
			);
			const messages = useToastStore.getState().toasts.map(toast => toast.message);
			expect(messages).not.toContain("Waiting for browser…");
			expect(messages).toContain("Slow network");
			expect(useExtensionUiStore.getState().pendingRequests.map(request => request.id)).toEqual(["p-1", "p-3"]);
			expect(document.querySelector("[data-prompt-countdown]")).toBeNull();
			expect(buttonWithText(translate("extDialog.submit"))).toBeUndefined();
		} finally {
			await act(async () => useExtensionUiStore.getState().endInlineLogin());
		}
	});

	it("names a code paste outside the login panel as a sign-in step, in the UI language, with no countdown", async () => {
		await mount();
		// The bridge's MCP sign-in: its page first, then stock's paste prompt as the placeholder.
		await push(
			{
				type: "extension_ui_request",
				id: "mcp-url",
				method: "open_url",
				url: "https://auth.linear.app/authorize?state=s",
				launchUrl: "http://localhost:3334/launch",
			},
			{
				type: "extension_ui_request",
				id: "mcp-paste",
				method: "input",
				title: "MCP OAuth authorization",
				placeholder: "Paste the authorization code (or full redirect URL):",
				timeout: 600_000,
			},
		);
		const open = buttonWithText(translate("extDialog.openUrl.open"));
		if (!open) throw new Error("open_url card missing");
		await click(open);
		const card = container.textContent ?? "";
		expect(card).toContain(translate("extDialog.oauthPaste.title", { host: "auth.linear.app" }));
		expect(card).toContain(translate("extDialog.oauthPaste.hint"));
		expect(card).not.toContain("Paste the authorization code");
		expect(card).not.toContain("MCP OAuth authorization");
		expect(document.querySelector("[data-prompt-countdown]")).toBeNull();
		expect(document.querySelector("input")?.getAttribute("aria-label")).toBe(translate("extDialog.oauthPaste.field"));
	});

	it("fills the composer for set_editor_text and keeps the extension title with its tab", async () => {
		await mount();
		let editorDetail: { text?: string; images?: unknown[]; prepend?: boolean } | undefined;
		window.addEventListener(
			"omp:fill-composer",
			(event: Event) => {
				editorDetail = (event as CustomEvent<{ text?: string; images?: unknown[]; prepend?: boolean }>).detail;
			},
			{ once: true },
		);

		await push(
			{
				type: "extension_ui_request",
				id: "editor-1",
				method: "set_editor_text",
				text: "restored draft",
				images: [{ type: "image", data: "aW1hZ2U=", mimeType: "image/png" }],
				prepend: true,
			},
			{ type: "extension_ui_request", id: "title-1", method: "setTitle", title: "Extension task" },
		);

		expect(editorDetail).toEqual({
			text: "restored draft",
			images: [{ type: "image", data: "aW1hZ2U=", mimeType: "image/png" }],
			prepend: true,
			tabId: null,
		});
		// The title lives in the tab's store; the focused tab's title names the window (App).
		expect(useExtensionUiStore.getState().title).toBe("Extension task");
		expect(useExtensionUiStore.getState().pendingRequests).toEqual([]);
	});
});

describe("a child's question in its opener's dock", () => {
	it("shows the hidden child's card with its name and answers the child, not the opener", async () => {
		const { useTabsStore } = await import("../../stores/tabs");
		const { ensureTabRuntime } = await import("../../stores/tab-runtime");
		const { TabRuntimeProvider } = await import("../../lib/tab-runtime-provider");
		const { ChildAsks } = await import("./ChildAsks");
		const { deleteSessionRuntime } = await import("../../stores/session-runtime-context");
		await mount();
		useTabsStore.setState({
			activeTabId: "opener",
			split: null,
			tabs: [
				{ id: "opener", cwd: "/w", status: "ready", unreadDone: false } as never,
				{
					id: "child",
					cwd: "/w",
					status: "ready",
					unreadDone: false,
					openedBy: "opener",
					title: "Fix login",
				} as never,
			],
		});
		const child = ensureTabRuntime("child");
		const childUi = child.stores.get("extensionUi") as unknown as typeof useExtensionUiStore;
		await act(async () => {
			childUi.getState().pushRequest({
				type: "extension_ui_request",
				id: "child-confirm",
				method: "confirm",
				title: "Push the branch?",
				message: "",
			});
		});
		await act(async () => {
			root.render(
				<I18nProvider>
					<TabRuntimeProvider tabId="opener">
						<AskDockSlot />
						<ChildAsks openerTabId="opener" />
					</TabRuntimeProvider>
				</I18nProvider>,
			);
		});
		await flush();
		expect(document.querySelector(".omp-ask-dock [data-prompt-card]")?.textContent).toContain("Push the branch?");
		expect(document.querySelector("[data-prompt-from-child]")?.textContent).toBe(
			translate("extDialog.fromChild", { title: "Fix login" }),
		);
		const cancel = buttonWithText("Cancel");
		if (!cancel) throw new Error("the child's confirm has no Cancel");
		await click(cancel);
		expect(respondExtensionUi).toHaveBeenCalledWith(
			{ type: "extension_ui_response", id: "child-confirm", cancelled: true },
			"child",
		);
		expect(document.querySelector("[data-prompt-from-child]")).toBeNull();
		deleteSessionRuntime("child");
		deleteSessionRuntime("opener");
		useTabsStore.setState({ tabs: [], activeTabId: null });
	});

	describe("Orca's question card behaviours (#69 1e)", () => {
		const twoQuestions = {
			type: "extension_ui_request" as const,
			id: "ask-two",
			method: "ask" as const,
			questions: [
				{ id: "env", question: "Where?", options: [{ label: "Staging" }, { label: "Production" }] },
				{ id: "when", question: "When?", options: [{ label: "Now" }, { label: "Later" }] },
			],
		};
		const shownQuestion = () => dockedCard().textContent ?? "";

		it("shows a single-select pick as chosen for a moment before the next question (Orca's auto-advance)", async () => {
			useTimeoutClock();
			await mount({ withComposerDock: true });
			await push(twoQuestions);
			const option = buttonWithText("Staging");
			if (!option) throw new Error("missing Staging");
			await click(option);
			expect(shownQuestion()).toContain("Where?");
			const chosen = option as unknown as Element;
			expect(chosen.getAttribute("aria-checked") ?? chosen.getAttribute("aria-pressed")).toBe("true");
			await advance(260);
			expect(shownQuestion()).toContain("When?");
		});

		it("lets a custom answer replace the pick before its advance fires", async () => {
			useTimeoutClock();
			await mount({ withComposerDock: true });
			await push(twoQuestions);
			await press(dockedCard(), "1");
			const field = document.querySelector("[data-ask-answer-field]") as unknown as HTMLInputElement;
			await typeInto(field, "Canary");
			await advance(250);
			expect(shownQuestion()).toContain("Where?");
			expect(document.querySelector("[data-choice]")?.getAttribute("aria-checked")).toBe("false");
			expect(field.value).toBe("Canary");
			expect(respondExtensionUi).not.toHaveBeenCalled();
		});

		it("folds the card to a strip above the composer and back, sending nothing (Orca's prompt collapse)", async () => {
			await mount({ withComposerDock: true });
			await push(twoQuestions);
			const collapse = (dockedCard() as unknown as Element).querySelector(
				"[data-prompt-collapse]",
			) as unknown as TestElement | null;
			if (!collapse) throw new Error("missing collapse");
			await click(collapse);
			const strip = document.querySelector("[data-prompt-strip]") as unknown as TestElement | null;
			expect(strip?.textContent).toContain("Where?");
			expect((dockedCard() as unknown as Element).hasAttribute("hidden")).toBe(true);
			const expand = (strip as unknown as Element | null)?.querySelector("button") as unknown as TestElement | null;
			if (!expand) throw new Error("missing expand");
			await click(expand);
			expect(document.querySelector("[data-prompt-strip]")).toBeNull();
			expect((dockedCard() as unknown as Element).hasAttribute("hidden")).toBe(false);
		});
	});
});
