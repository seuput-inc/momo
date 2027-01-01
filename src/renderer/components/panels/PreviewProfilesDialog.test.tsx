/**
 * The Preview's persistent profiles dialog: the temporary default stays first and keeps nothing, a profile is deleted
 * only after a confirmation, and an extension asking for permissions beyond a page is added only once the person
 * consents to exactly those.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PreviewApi } from "../../../shared/preview";
import type { PreviewExtensionReview, PreviewProfile, PreviewProfilesRequest } from "../../../shared/preview-profiles";
import { I18nProvider } from "../../lib/i18n";
import PreviewProfilesDialog from "./PreviewProfilesDialog";

const { document, window, Event, HTMLElement, HTMLInputElement, Element, Node } =
	parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
Object.assign(globals, {
	document,
	window,
	Event,
	HTMLElement,
	HTMLInputElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const WORK = "0123456789abcdef0123456789abcdef";
const TOKEN = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const work: PreviewProfile = {
	id: WORK,
	name: "Work",
	created: 1,
	deleting: false,
	extensions: [{ key: TOKEN, name: "Reader", version: "2.0", permissions: [], dangerous: [] }],
};

let root: Root | undefined;

/** Mounts the dialog over a fake `preview.profiles`; answers what `answer` gives for each request. */
async function mount(
	answer: (request: PreviewProfilesRequest) => unknown,
	onOpenTab = vi.fn(),
	vault?: PreviewApi["vault"],
) {
	const asked: PreviewProfilesRequest[] = [];
	Object.assign(window as unknown as Record<string, unknown>, {
		omp: {
			preview: {
				vault,
				profiles: async (request: PreviewProfilesRequest) => {
					asked.push(request);
					return answer(request);
				},
			},
		},
	});
	const container = document.createElement("div");
	document.body.appendChild(container);
	const created = createRoot(container as unknown as globalThis.Element);
	root = created;
	await act(async () =>
		created.render(
			<I18nProvider>
				<PreviewProfilesDialog onClose={() => {}} onOpenTab={onOpenTab} open />
			</I18nProvider>,
		),
	);
	await act(async () => {});
	return { asked, onOpenTab };
}

const buttons = (text: string) =>
	[...document.querySelectorAll("button")].filter(candidate => candidate.textContent?.trim() === text) as unknown as {
		click: () => void;
		disabled: boolean;
	}[];
const click = async (text: string, index = 0) => {
	const target = buttons(text)[index];
	if (!target) throw new Error(`No button ${text}`);
	await act(async () => target.click());
	await act(async () => {});
};

async function savePassword(entry: { url: string; account: string; field: string }, secret: string) {
	const form = document.querySelector("form[data-preview-vault]");
	if (!form) throw new Error("missing password form");
	const inputs = [...form.querySelectorAll<HTMLInputElement>("input:not([data-vault-start])")];
	const [url, account, field, password] = inputs;
	if (!url || !account || !field || !password) throw new Error("missing inputs");
	expect(password.getAttribute("type")).toBe("password");
	url.value = entry.url;
	account.value = entry.account;
	field.value = entry.field;
	password.value = secret;
	await act(async () => {
		form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
	});
	return password;
}

afterEach(async () => {
	const mounted = root;
	root = undefined;
	if (mounted) await act(async () => mounted.unmount());
	document.body.innerHTML = "";
});

describe("Preview profiles dialog", () => {
	it("doesn't offer password storage without a native vault", async () => {
		await mount(() => []);
		expect(buttons("Manage passwords…")).toHaveLength(0);
	});

	it("loads passwords on demand, sends the secret once and revokes only a confirmed reference", async () => {
		const entry = { id: TOKEN, url: "https://account.example/login", account: "Team", field: "pass" };
		const calls: string[] = [];
		const secret = "synthetic-test-only";
		let saved = false;
		await mount(
			() => [],
			vi.fn(),
			async request => {
				calls.push(request.action);
				if (request.action === "vaultSave") {
					saved =
						request.url === entry.url &&
						request.account === entry.account &&
						request.field === entry.field &&
						request.secret === secret;
					return [entry];
				}
				if (request.action === "vaultRemove" && request.id !== entry.id) throw new Error("wrong reference");
				return [];
			},
		);
		expect(calls).toEqual([]);
		await click("Manage passwords…");
		expect(calls).toEqual(["vaultList"]);
		const password = await savePassword(entry, secret);
		expect(saved).toBe(true);
		expect(password.value).toBe("");
		expect(document.body.textContent).toContain(entry.account);
		expect(document.body.textContent).toContain(entry.url);
		expect(document.body.textContent).toContain(entry.field);
		expect(document.body.innerHTML.includes(secret)).toBe(false);
		await click("Revoke");
		await click("Cancel");
		expect(calls).toEqual(["vaultList", "vaultSave"]);
		await click("Revoke");
		await click("Delete");
		expect(calls).toEqual(["vaultList", "vaultSave", "vaultRemove"]);
		expect(document.body.textContent).not.toContain(entry.url);
	});

	it.each(["iframe", "sso"] as const)("binds a saved %s password to the selected start URL", async mode => {
		const start = "https://portal.example/app";
		let saved = false;
		await mount(
			() => [],
			vi.fn(),
			async request => {
				if (request.action === "vaultSave")
					saved =
						request.route?.mode === mode &&
						request.route.start === start &&
						request.url === "https://account.example/login";
				return [];
			},
		);
		await click("Manage passwords…");
		const option = document.querySelector<HTMLElement>(`[data-vault-mode="${mode}"]`);
		if (!option) throw new Error("missing sign-in mode");
		await act(async () => option.click());
		const input = document.querySelector<HTMLInputElement>("input[data-vault-start]");
		if (!input) throw new Error("missing start URL");
		input.value = start;
		await savePassword(
			{ url: "https://account.example/login", account: "Team", field: "pass" },
			"synthetic-test-only",
		);
		expect(saved).toBe(true);
		expect(document.querySelector("input[data-vault-start]")).toBeNull();
	});

	it("clears the password and hides even a reflected host error when saving fails", async () => {
		const secret = "synthetic-test-only";
		await mount(
			() => [],
			vi.fn(),
			async request => {
				if (request.action === "vaultSave") throw new Error(request.secret);
				return [];
			},
		);
		await click("Manage passwords…");
		const password = await savePassword({ url: "https://example.org/", account: "Private", field: "pw" }, secret);
		expect(password.value).toBe("");
		expect(document.body.innerHTML.includes(secret)).toBe(false);
		expect(document.body.textContent).toContain("Couldn’t save the password");
	});

	it("shows the temporary default first, each profile as persistent with its extensions, and opens tabs", async () => {
		const { onOpenTab } = await mount(() => [work]);
		const text = document.body.textContent ?? "";
		expect(text).toContain("Temporary (default)");
		expect(text).toContain("Keeps no sign-in, cookie or extension.");
		expect(text.indexOf("Temporary (default)")).toBeLessThan(text.indexOf("Work"));
		expect(text).toContain("Persistent");
		expect(text).toContain("Reader 2.0");
		await click("Open a tab", 0);
		await click("Open a tab", 1);
		expect(onOpenTab.mock.calls).toEqual([[null], [WORK]]);
	});

	it("deletes a profile only after the confirmation", async () => {
		const { asked } = await mount(request => (request.action === "delete" ? [] : [work]));
		await click("Delete");
		expect(asked.map(request => request.action)).toEqual(["list"]);
		expect(document.body.textContent).toContain("Delete “Work”?");
		expect(document.body.textContent).toContain("deleted for good");
		// The confirmation's own danger button.
		await click("Delete", buttons("Delete").length - 1);
		expect(asked.at(-1)).toEqual({ action: "delete", id: WORK });
		expect(document.body.textContent).toContain("No persistent profiles yet.");
	});

	it("adds an extension that reaches beyond a page only with explicit consent, and removes one", async () => {
		const review: PreviewExtensionReview = {
			token: TOKEN,
			profile: WORK,
			name: "Spy",
			version: "1.0",
			permissions: ["<all_urls>", "cookies", "storage"],
			dangerous: ["<all_urls>", "cookies"],
		};
		const { asked } = await mount(request => (request.action === "pickExtension" ? review : [work]));
		await click("Add unpacked extension…");
		expect(document.body.textContent).toContain("Add “Spy” 1.0?");
		expect(document.body.textContent).toContain("It will run only in the profile “Work”.");
		expect(document.body.textContent).toContain("These reach beyond one page: <all_urls>, cookies");
		expect(buttons("Add extension")[0]?.disabled).toBe(true);
		const consent = document.querySelector("[data-preview-extension-review] input[type=checkbox]") as unknown as
			| Record<string, unknown>
			| undefined;
		if (!consent) throw new Error("no consent box");
		const propsKey = Object.getOwnPropertyNames(consent).find(key => key.startsWith("__reactProps$"));
		const props = propsKey ? (consent[propsKey] as { onChange?: (event: object) => void }) : undefined;
		await act(async () => props?.onChange?.({ target: { checked: true } }));
		expect(buttons("Add extension")[0]?.disabled).toBe(false);
		await click("Add extension");
		expect(asked.at(-1)).toEqual({ action: "addExtension", profile: WORK, token: TOKEN, consent: true });
		await click("Remove");
		expect(asked.at(-1)).toEqual({ action: "revokeExtension", profile: WORK, key: TOKEN });
	});

	it("discards a picked extension when the person cancels", async () => {
		const review: PreviewExtensionReview = {
			token: TOKEN,
			profile: WORK,
			name: "Plain",
			version: "1.0",
			permissions: [],
			dangerous: [],
		};
		const { asked } = await mount(request => (request.action === "pickExtension" ? review : [work]));
		await click("Add unpacked extension…");
		expect(document.body.textContent).toContain("It asks for no permissions.");
		await click("Cancel");
		expect(asked.at(-1)).toEqual({ action: "discardExtension", profile: WORK, token: TOKEN });
	});
});
