import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ProviderInfo } from "../../../../shared/rpc-types";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { type ProviderCatalog, useProviderCatalog } from "./ProviderList";
import type { ProviderLogin } from "./ProviderLogin";
import { ProviderPicker } from "./ProviderPicker";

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

function row(id: string, name: string, partial: Partial<ProviderInfo> = {}): ProviderInfo {
	return { id, name, authenticated: false, loginAvailable: true, disabled: false, modelCount: 0, ...partial };
}

// Stock's own names, in the catalog's (company) order rather than the featured order.
const stock = [
	row("anthropic", "Anthropic (Claude Pro/Max)"),
	row("deepseek", "DeepSeek"),
	row("google-gemini-cli", "Google Cloud Code Assist (Gemini CLI)"),
	row("groq", "Groq"),
	row("openai-codex", "ChatGPT Plus/Pro (Codex Subscription)"),
	row("openrouter", "OpenRouter"),
	row("xai", "xAI API"),
	row("xai-oauth", "xAI Grok OAuth (SuperGrok or X Premium+)"),
];

const withGoogle = [
	...stock,
	row("google", "Gemini API key"),
	row("google-ai-ultra", "Sign in with Google (AI Ultra)"),
];

function catalogOf(providers: ProviderInfo[]): ProviderCatalog {
	return {
		providers,
		customConfigs: [],
		options: null,
		loading: false,
		error: null,
		configError: null,
		refreshPending: false,
		sidecarReady: true,
		loginReady: true,
		load: vi.fn(),
	} as unknown as ProviderCatalog;
}

function fakeLogin(): ProviderLogin & { start: ReturnType<typeof vi.fn> } {
	return {
		state: { providerId: null, running: false },
		busy: false,
		start: vi.fn(async () => true),
		submit: vi.fn(),
		cancel: vi.fn(),
	} as unknown as ProviderLogin & { start: ReturnType<typeof vi.fn> };
}

const roots: Root[] = [];
async function mount(
	providers: ProviderInfo[],
	login: ProviderLogin,
	showConnectedFeatured = false,
	headingLevel?: 2 | 4,
) {
	const root = createRoot(document.body as unknown as Element);
	await act(async () =>
		root.render(
			<I18nProvider>
				<ProviderPicker
					catalog={catalogOf(providers)}
					headingLevel={headingLevel}
					login={login}
					showConnectedFeatured={showConnectedFeatured}
				/>
			</I18nProvider>,
		),
	);
	roots.push(root);
}

afterEach(async () => {
	for (const root of roots) await act(async () => root.unmount());
	roots.length = 0;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useModelStore.getState().reset();
	useSessionStore.getState().reset();
});

const featuredIds = () =>
	Array.from(document.querySelectorAll("[data-featured-provider]")).map(
		item => item.getAttribute("data-featured-provider") ?? "",
	);
const otherIds = () =>
	Array.from(document.querySelectorAll("[data-provider-picker] [data-provider-connect]")).map(
		item => item.getAttribute("data-provider-connect") ?? "",
	);

describe("ProviderPicker featured group", () => {
	it("features only Claude, Gemini, GPT and OpenRouter in display order, without plan names", async () => {
		await mount(withGoogle, fakeLogin());
		expect(featuredIds()).toEqual(["anthropic", "google-ai-ultra", "openai-codex", "openrouter"]);
		const names = Array.from(document.querySelectorAll("[data-featured-provider] > button:first-child"));
		expect(names.map(item => item.textContent)).toEqual([
			`Claude${translate("providers.featured.methodsShort")}`,
			`Gemini${translate("providers.featured.subscriptionShort")}`,
			`GPT${translate("providers.featured.subscriptionShort")}`,
			`OpenRouter${translate("providers.featured.apiKeyShort")}`,
		]);
		// Each card carries the brand mark.
		expect(document.querySelectorAll("[data-featured-provider] [data-provider-mark]").length).toBe(4);
		expect(otherIds()).toEqual(["deepseek", "google-gemini-cli", "groq", "xai", "xai-oauth"]);
		expect(document.body.textContent).toContain(translate("providers.other.title"));
		// The featured group sits above the others in the document.
		const group = document.querySelector("[data-featured-providers]");
		const rest = document.querySelector("[data-provider-picker]");
		expect(group && rest && group.compareDocumentPosition(rest) & 4).toBeTruthy();
	});

	it("names its groups one level under the heading that holds it: h4 in a Settings section, h2 on first run", async () => {
		await mount(stock, fakeLogin());
		const levels = () => Array.from(document.querySelectorAll("h2, h3, h4")).map(heading => heading.tagName);
		expect(levels()).toEqual(["H4", "H4"]);
		for (const root of roots) await act(async () => root.unmount());
		roots.length = 0;
		await mount(stock, fakeLogin(), true, 2);
		expect(levels()).toEqual(["H2", "H2"]);
	});

	it("requests the matching provider for featured brands and the remaining Grok and Gemini CLI logins", async () => {
		const login = fakeLogin();
		await mount(stock, login);
		const click = (selector: string) =>
			act(async () => (document.querySelector(selector) as unknown as HTMLButtonElement).click());
		await click('[data-featured-provider="openai-codex"] button');
		await click('[data-featured-provider="anthropic"] button');
		await click('[data-featured-provider="openrouter"] button');
		for (const id of ["xai-oauth", "xai", "google-gemini-cli"]) {
			await click(`[data-provider-picker] [data-provider-connect="${id}"]`);
		}
		expect(login.start.mock.calls.map(call => call[0])).toEqual([
			"openai-codex",
			"anthropic",
			"openrouter",
			"xai-oauth",
			"xai",
			"google-gemini-cli",
		]);
	});

	it("shows a connected featured provider as connected on first run and leaves it out of Settings' picker", async () => {
		const connected = stock.map(item => (item.id === "anthropic" ? { ...item, authenticated: true } : item));
		await mount(connected, fakeLogin(), true);
		expect(featuredIds()).toContain("anthropic");
		const card = document.querySelector('[data-provider-connected="anthropic"]');
		expect(card?.textContent).toContain(translate("providerList.connected"));
		expect(document.querySelector('button[data-provider-connect="anthropic"]')).toBeNull();
		for (const root of roots.splice(0)) await act(async () => root.unmount());
		while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
		await mount(connected, fakeLogin(), false);
		expect(featuredIds()).toEqual(["openai-codex", "openrouter"]);
	});

	it("offers Google AI Ultra's sign-in as Google's card, with the Gemini API key inside it (omp 19.4.10+)", async () => {
		const login = fakeLogin();
		await mount(withGoogle, login);
		expect(featuredIds()).toEqual(["anthropic", "google-ai-ultra", "openai-codex", "openrouter"]);
		const card = document.querySelector('[data-featured-provider="google-ai-ultra"]');
		expect(card?.querySelector("button")?.textContent).toBe(
			`Gemini${translate("providers.featured.subscriptionShort")}`,
		);
		expect(card?.querySelector('[data-provider-mark="gemini"]')).not.toBeNull();
		expect(card?.querySelectorAll("button").length).toBe(2);
		// Neither Google login is repeated under Other providers.
		expect(otherIds()).toEqual(["deepseek", "google-gemini-cli", "groq", "xai", "xai-oauth"]);
		const click = (selector: string) =>
			act(async () => (document.querySelector(selector) as unknown as HTMLButtonElement).click());
		await click('[data-featured-provider="google-ai-ultra"] button');
		await click('[data-featured-provider="google-ai-ultra"] button[data-provider-connect="google"]');
		expect(login.start.mock.calls.map(call => call[0])).toEqual(["google-ai-ultra", "google"]);
	});

	it("keeps Google's card on an omp without the AI Ultra sign-in, as the Gemini API key alone", async () => {
		await mount([...stock, row("google", "Google Gemini")], fakeLogin());
		expect(featuredIds()).toEqual(["anthropic", "google-ai-ultra", "openai-codex", "openrouter"]);
		const card = document.querySelector('[data-featured-provider="google-ai-ultra"]');
		expect(card?.querySelectorAll("button").length).toBe(1);
		expect(card?.querySelector("button")?.getAttribute("data-provider-connect")).toBe("google");
		expect(card?.textContent).toBe(`Gemini${translate("providers.featured.apiKeyShort")}`);
	});

	it("is a flat search result without the group while searching", async () => {
		await mount(stock, fakeLogin());
		const input = document.querySelector('input[type="search"]') as unknown as Record<string, unknown>;
		input.value = "anthropic";
		const propsKey = Object.getOwnPropertyNames(input).find(key => key.startsWith("__reactProps$"));
		const props = input[propsKey ?? ""] as { onChange?: (event: object) => void };
		await act(async () => props.onChange?.({ target: input, currentTarget: input }));
		expect(document.querySelector("[data-featured-providers]")).toBeNull();
		expect(otherIds()).toEqual(["anthropic"]);
	});
});

describe("ProviderPicker while omp starts", () => {
	function LivePicker({ login }: { login: ProviderLogin }) {
		const catalog = useProviderCatalog({ active: false });
		return <ProviderPicker catalog={catalog} login={login} />;
	}

	async function mountLive(status: "starting" | "error", login: ProviderLogin) {
		useModelStore.setState({ providers: stock });
		useSessionStore.getState().setStatus(status, "/tmp/project");
		const root = createRoot(document.body as unknown as Element);
		await act(async () =>
			root.render(
				<I18nProvider>
					<LivePicker login={login} />
				</I18nProvider>,
			),
		);
		roots.push(root);
	}

	const chatgptCard = () =>
		document.querySelector<HTMLButtonElement>('[data-featured-provider="openai-codex"] button');

	it("lets a card start a sign-in while the session is starting, held until omp is ready", async () => {
		const login = fakeLogin();
		await mountLive("starting", login);
		expect(chatgptCard()?.disabled).toBe(false);
		expect(chatgptCard()?.getAttribute("title")).toBeNull();
		await act(async () => chatgptCard()?.click());
		expect(login.start).toHaveBeenCalledWith("openai-codex");
	});

	it("keeps the cards disabled, saying why, when the session failed", async () => {
		const login = fakeLogin();
		await mountLive("error", login);
		expect(chatgptCard()?.disabled).toBe(true);
		expect(document.body.textContent).toContain(translate("providers.notConnected"));
		await act(async () => chatgptCard()?.click());
		expect(login.start).not.toHaveBeenCalled();
	});
});
