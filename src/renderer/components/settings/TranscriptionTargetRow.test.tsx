/**
 * Settings › Dictation › Transcription: this computer by default; the OpenAI-compatible service's form, whose key is
 * write-only (sent once, never shown, the field empty again after the save), and a bad address refused as typed.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { TranscriptionTargetRequest, TranscriptionTargetState } from "../../../shared/transcription-target";
import { I18nProvider, translate } from "../../lib/i18n";
import { TranscriptionTargetRow } from "./TranscriptionTargetRow";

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

const KEY = "sk-typed-once-secret";
let state: TranscriptionTargetState = { active: "local", provider: null };
const command = vi.fn(async (request: TranscriptionTargetRequest): Promise<TranscriptionTargetState> => {
	if (request.action === "save")
		state = {
			active: "openai-compatible",
			provider: {
				baseUrl: request.provider.baseUrl,
				model: request.provider.model,
				hasApiKey: Boolean(request.provider.apiKey),
				needsReentry: false,
			},
		};
	if (request.action === "use") state = { ...state, active: request.target };
	if (request.action === "remove") state = { active: "local", provider: null };
	return state;
});
Object.assign(window as unknown as Record<string, unknown>, { omp: { transcriptionTarget: { command } } });

const roots: Root[] = [];
async function settle(): Promise<void> {
	await act(async () => {
		await Promise.resolve();
	});
}
async function mount(): Promise<void> {
	const root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<TranscriptionTargetRow />
			</I18nProvider>,
		);
	});
	await settle();
	roots.push(root);
}

afterEach(async () => {
	for (const root of roots.splice(0)) await act(async () => root.unmount());
	document.body.innerHTML = "";
	state = { active: "local", provider: null };
	command.mockClear();
});

function reactProps(element: object): Record<string, (event: object) => void> {
	const record = element as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	if (!key) throw new Error("react props not found");
	return record[key] as Record<string, (event: object) => void>;
}

function field(label: string): Element {
	const tag = [...document.body.querySelectorAll("label")].find(item => (item.textContent ?? "").trim() === label);
	const control = tag ? document.body.querySelector(`[id="${tag.getAttribute("for")}"]`) : null;
	if (!control) throw new Error(`field "${label}" missing`);
	return control as unknown as Element;
}

async function type(label: string, value: string): Promise<void> {
	await act(async () => reactProps(field(label)).onChange({ target: { value }, currentTarget: { value } }));
}

async function choose(value: string): Promise<void> {
	const select = document.body.querySelector("select");
	if (!select) throw new Error("select missing");
	await act(async () => reactProps(select).onChange({ target: { value } }));
	await settle();
}

async function submit(): Promise<void> {
	await act(async () =>
		reactProps(document.body.querySelector("[data-transcription-service]") as object).onSubmit({
			preventDefault() {},
		}),
	);
	await settle();
}

describe("TranscriptionTargetRow", () => {
	it("starts on this computer and shows no service form", async () => {
		await mount();
		expect(command).toHaveBeenCalledWith({ action: "get" });
		expect(document.body.querySelector("select")?.getAttribute("aria-label")).toBe(
			translate("settings.dictation.target"),
		);
		expect(document.body.querySelector("[data-transcription-service]")).toBeNull();
	});

	it("saves the service with the key once, then keeps the key out of the page and shows it as kept", async () => {
		await mount();
		await choose("openai-compatible");
		// Picking the service without one saved only opens the form: takes stay local until Save.
		expect(command).toHaveBeenCalledTimes(1);
		await type(translate("settings.dictation.baseUrl"), "https://api.groq.com/openai/v1/");
		await type(translate("settings.dictation.model"), "whisper-large-v3-turbo");
		await type(translate("settings.dictation.apiKey"), KEY);
		expect(field(translate("settings.dictation.apiKey")).getAttribute("type")).toBe("password");
		expect((field(translate("settings.dictation.apiKey")) as unknown as { value: string }).value).toBe(KEY);
		await submit();
		expect(command).toHaveBeenLastCalledWith({
			action: "save",
			provider: { baseUrl: "https://api.groq.com/openai/v1/", model: "whisper-large-v3-turbo", apiKey: KEY },
		});
		const key = field(translate("settings.dictation.apiKey"));
		expect((key as unknown as { value: string }).value).toBe("");
		expect(key.getAttribute("placeholder")).toBe(translate("settings.dictation.apiKeyKept"));
		expect(document.body.innerHTML).not.toContain(KEY);

		await choose("local");
		expect(command).toHaveBeenLastCalledWith({ action: "use", target: "local" });
		expect(document.body.querySelector("[data-transcription-service]")).toBeNull();
	});

	it("refuses an address that is not http or https as it is typed, and does not save it", async () => {
		await mount();
		await choose("openai-compatible");
		await type(translate("settings.dictation.baseUrl"), "ftp://example.com/v1");
		await type(translate("settings.dictation.model"), "whisper-1");
		expect(document.body.textContent).toContain("must start with https:// or http://");
		await submit();
		expect(command).toHaveBeenCalledTimes(1);
	});
});
