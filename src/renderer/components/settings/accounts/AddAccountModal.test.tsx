import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import type { RpcCommand } from "../../../../shared/rpc-types";
import { I18nProvider, loadLocale, setLanguageOverride, translate } from "../../../lib/i18n";
import { createAccountsStore } from "../../../stores/accounts";
import type { ExtensionUiStore } from "../../../stores/extension-ui";
import { sessionRuntimeStore, setFocusedSessionRuntime } from "../../../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../../../stores/tabs";
import type * as ClaudeConnection from "../providers/ClaudeConnection";
import { useProviderConnection } from "../providers/ClaudeConnection";
import type { ProviderLogin } from "../providers/ProviderLogin";
import { AddAccountModal } from "./AddAccountModal";

// The sign-in itself (stock's `login` and its prompts) is ProviderLogin's; the dialog only has to start it in the
// account's session and act on its end.
const signIn = vi.hoisted(() => ({
	start: null as unknown as ReturnType<typeof import("vitest").vi.fn<(id: string) => Promise<boolean>>>,
	connected: null as null | ((id: string) => Promise<void>),
}));
vi.mock("../providers/ClaudeConnection", () => ({ useProviderConnection: vi.fn() }));

function stubConnection(onConnected: (id: string) => Promise<void>) {
	signIn.connected = onConnected;
	const login: ProviderLogin = {
		state: {
			providerId: null,
			running: false,
			since: 0,
			link: null,
			prompt: null,
			progress: null,
			error: null,
			resumed: false,
		},
		busy: false,
		start: signIn.start,
		submit: () => {},
		cancel: () => {},
	};
	return { login, claudePanel: null, retryLogin: () => {} };
}

async function restoreProviderConnection() {
	const actual = await vi.importActual<typeof ClaudeConnection>("../providers/ClaudeConnection");
	vi.mocked(useProviderConnection).mockImplementation(actual.useProviderConnection);
}

const { document, window, Event, HTMLElement, Node, Element } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	Element,
	IS_REACT_ACT_ENVIRONMENT: true,
});

const initialTabs = useTabsStore.getState();
let root: Root | null = null;

const ompAccount: RegisteredAccount = {
	id: "acct_omp_new",
	kind: "omp",
	backend: { kind: "omp" },
	label: "OMP",
	enabled: true,
	identity: null,
	storage: { kind: "omp_profile", isolated: true },
	customBaseUrl: null,
	cachedModels: [
		{
			id: "claude-sonnet-5-5",
			name: "Claude Sonnet 5.5",
			provider: "omp",
			subProvider: "anthropic",
			reasoning: true,
		},
	],
	status: { state: "ready" },
	createdAtMs: 1,
	updatedAtMs: 1,
	lastVerifiedAtMs: 1,
};

const loginProviders = [
	"openai-codex",
	"anthropic",
	"google",
	"antigravity-cli",
	"openrouter",
	"xai-oauth",
	"github-copilot",
].map(id => ({ id, name: id, available: true }));

/** An id the page made itself, in the shape the core takes as the tab's. */
const pageTabId = expect.stringMatching(/^[0-9a-f]{16}$/);
const signInTab = { accountId: ompAccount.id, tabId: "tab-sign-in", cwd: "/", kind: "chat", status: "ready" } as const;
const ultra = { id: "google-ai-ultra", name: "Google AI Ultra", available: true };

function fakeHost(installed = loginProviders, available = installed) {
	useTabsStore.setState({
		tabs: [{ id: "visible", cwd: "/", status: "ready", kind: "chat" } as SessionTab],
		activeTabId: "visible",
	});
	const accounts = {
		list: vi.fn(async () => ({ accounts: [ompAccount], revision: 2 })),
		probeHost: vi.fn(async () => ({ clis: [], ompInstalled: true })),
		verify: vi.fn(() => new Promise<never>(() => {})),
		addOmp: vi.fn(async () => ({ ok: true, account: ompAccount, error: null })),
		remove: vi.fn(async () => ({ ok: true, error: null })),
	};
	const tabs = {
		spawn: vi.fn(async ({ device }: { device?: string }) => {
			useTabsStore.getState().applyTabStatus({ ...signInTab, device });
			return { tabId: signInTab.tabId };
		}),
		setSelection: vi.fn(async (): Promise<{ ok: boolean; error: string | null }> => ({ ok: true, error: null })),
		close: vi.fn(async () => true),
	};
	const listProviders = vi.fn(async () => ({ options: { loginProviders: installed } }));
	// Keep the tab runtime's ready gate between the dialog and the host.
	const commandForTab = vi.fn(async (_id: string, command: RpcCommand) => ({
		type: "response",
		command: command.type,
		success: true,
		data: { providers: available },
	}));
	Reflect.set(window, "omp", { accounts, tabs, models: { listProviders }, rpc: { commandForTab } });
	return { accounts, tabs, commandForTab, listProviders, store: createAccountsStore(() => accounts as never) };
}

async function mount(host: ReturnType<typeof fakeHost>, props: { deviceName?: string; device?: string } = {}) {
	const onAdded = vi.fn();
	const onClose = vi.fn();
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<AddAccountModal accountsStore={host.store} onAdded={onAdded} onClose={onClose} open {...props} />
			</I18nProvider>,
		);
	});
	// Standalone dialog tests load the host probe and account actions on first use.
	await act(() => vi.dynamicImportSettled());
	return { onAdded, onClose };
}

const click = async (selector: string) => {
	const target = document.querySelector<HTMLButtonElement>(selector);
	if (!target) throw new Error(`no ${selector}`);
	await act(async () => target.click());
	await act(async () => {});
};
const dialogText = () => document.body.querySelector('[role="dialog"]')?.textContent ?? "";

beforeEach(() => {
	vi.mocked(useProviderConnection).mockImplementation(stubConnection);
	signIn.start = vi.fn(async () => true);
	signIn.connected = null;
});

afterEach(async () => {
	if (root) {
		await act(async () => root?.unmount());
		root = null;
	}
	document.body.innerHTML = "";
	Reflect.deleteProperty(window, "omp");
	setLanguageOverride(null);
	setFocusedSessionRuntime(null);
	useTabsStore.getState().reset();
	useTabsStore.setState(initialTabs);
});

describe("AddAccountModal › OMP", () => {
	it.each([
		["ko", "주요 프로바이더", "로그인 없이 추가"],
		["en", "Popular providers", "Add without signing in"],
	] as const)(
		"lists the sign-in providers inside the dialog in %s, adding nothing yet",
		async (lang, heading, skip) => {
			await loadLocale(lang);
			setLanguageOverride(lang);
			const host = fakeHost();
			await mount(host);
			const first = document.querySelector('[data-add-account-step="category"]')!;
			expect(Array.from(first.querySelectorAll("button"), row => row.textContent)).toEqual([
				"Antigravity",
				"Claude Code",
				"Codex",
				"OMP",
			]);
			expect(first.textContent).not.toContain(lang === "ko" ? "CLI 도구" : "Provider CLI");
			await click('[data-wizard-category="omp"]');

			expect(document.querySelector('[data-add-account-step="omp"]')).not.toBeNull();
			expect(dialogText()).toContain(heading);
			expect(dialogText()).toContain(skip);
			// Stock's roster: the popular ones as cards, the rest as rows, each with its own connect action.
			for (const id of [
				"openai-codex",
				"anthropic",
				"antigravity-cli",
				"google",
				"openrouter",
				"xai-oauth",
				"github-copilot",
			])
				expect(document.querySelector(`[data-provider-connect="${id}"]`), id).not.toBeNull();
			expect(document.querySelector('input[type="search"], [role="searchbox"], input')).not.toBeNull();
			for (const gone of ["분리", "isolat", "Isolat", "가져오기", "Import", "existing", "비-OMP", "non-OMP"])
				expect(dialogText()).not.toContain(gone);
			expect(host.accounts.addOmp).not.toHaveBeenCalled();
			expect(host.tabs.spawn).not.toHaveBeenCalled();

			// Back out: nothing was added, so nothing is removed.
			await click("[data-wizard-omp-back]");
			expect(document.querySelector('[data-add-account-step="category"]')).not.toBeNull();
			expect(host.accounts.remove).not.toHaveBeenCalled();
		},
	);

	it("adds the account on a pick, signs the provider in on the account's own hidden session and closes it", async () => {
		const host = fakeHost();
		const { onAdded, onClose } = await mount(host);
		await click('[data-wizard-category="omp"]');
		await click('[data-provider-connect="openai-codex"]');

		expect(host.accounts.addOmp).toHaveBeenCalledTimes(1);
		expect(host.accounts.addOmp).toHaveBeenCalledWith({ label: "OMP", mode: "isolated" });
		expect(host.tabs.spawn).toHaveBeenCalledExactlyOnceWith({
			tabId: pageTabId,
			kind: "chat",
			background: true,
			ompSignInAccountId: ompAccount.id,
		});
		expect(host.tabs.setSelection).not.toHaveBeenCalled();
		expect(signIn.start).toHaveBeenCalledTimes(1);
		expect(signIn.start).toHaveBeenCalledWith("openai-codex");
		expect(useProviderConnection).toHaveBeenCalledWith(expect.any(Function), undefined, {
			accountId: "acct_omp_new",
			device: undefined,
		});
		expect(onAdded).not.toHaveBeenCalled();

		// Another pick stays in the same account and session.
		await click('[data-provider-connect="openrouter"]');
		expect(host.accounts.addOmp).toHaveBeenCalledTimes(1);
		expect(host.tabs.spawn).toHaveBeenCalledTimes(1);
		expect(signIn.start).toHaveBeenLastCalledWith("openrouter");

		// Neither the session close nor the registry's model probe has answered.
		host.tabs.close.mockReturnValueOnce(new Promise(() => {}));
		await act(async () => signIn.connected?.("openrouter"));
		expect(host.accounts.verify).toHaveBeenCalledExactlyOnceWith({ id: ompAccount.id, modelsOnly: true });
		await act(async () => {});
		expect(host.tabs.close).toHaveBeenCalledWith("tab-sign-in");
		expect(host.accounts.remove).not.toHaveBeenCalled();
		expect(onAdded).toHaveBeenCalledWith("acct_omp_new");
		expect(onClose).toHaveBeenCalled();
	});

	it("takes the account back out when the dialog is left before a provider is connected", async () => {
		const host = fakeHost();
		await mount(host);
		await click('[data-wizard-category="omp"]');
		await click('[data-provider-connect="anthropic"]');
		expect(host.accounts.addOmp).toHaveBeenCalledTimes(1);

		await act(async () => root?.unmount());
		root = null;
		await act(async () => {});
		expect(host.tabs.close).toHaveBeenCalledWith("tab-sign-in");
		expect(host.accounts.remove).toHaveBeenCalledWith({ id: "acct_omp_new" });
	});

	it("says why and keeps the list when the account's session cannot start", async () => {
		const host = fakeHost();
		host.tabs.spawn.mockImplementationOnce(async () => {
			useTabsStore.getState().applyTabStatus({ ...signInTab, status: "starting" });
			useTabsStore.getState().applyTabStatus({ ...signInTab, status: "error", message: "omp is not installed" });
			return { tabId: signInTab.tabId };
		});
		await mount(host);
		await click('[data-wizard-category="omp"]');
		await click('[data-provider-connect="anthropic"]');

		expect(dialogText()).toContain("omp is not installed");
		expect(host.tabs.close).toHaveBeenCalledWith("tab-sign-in");
		expect(signIn.start).not.toHaveBeenCalled();
		expect(document.querySelector('[data-provider-connect="anthropic"]')).not.toBeNull();
	});

	it("adds the account alone when asked to, opening no session", async () => {
		const host = fakeHost();
		const { onAdded } = await mount(host);
		await click('[data-wizard-category="omp"]');
		await click("[data-wizard-omp-without-sign-in]");

		expect(host.accounts.addOmp).toHaveBeenCalledWith({ label: "OMP", mode: "isolated" });
		expect(host.tabs.spawn).not.toHaveBeenCalled();
		expect(host.accounts.remove).not.toHaveBeenCalled();
		expect(onAdded).toHaveBeenCalledWith("acct_omp_new");
	});

	it.each([undefined, "mini"])(
		"checks the sign-in session's Google methods on %s before dispatching login",
		async device => {
			const host = fakeHost([...loginProviders, ultra], loginProviders);
			await mount(host, { device, deviceName: device });
			await click('[data-wizard-category="omp"]');
			expect(host.listProviders).toHaveBeenCalledWith(device, { rosterOnly: true });
			await click('[data-provider-connect="google-ai-ultra"]');
			expect(signIn.start).not.toHaveBeenCalled();
			expect(document.querySelector('[data-provider-connect="google-ai-ultra"]')).toBeNull();
			await click('[data-provider-connect="antigravity-cli"]');
			expect(signIn.start).toHaveBeenCalledWith("antigravity-cli");
		},
	);

	it.each([undefined, "mini"])(
		"forwards every audited stock login ID to the selected session on %s",
		async device => {
			await restoreProviderConnection();
			const audit = readFileSync("docs/design/settings-account-login-roster.csv", "utf8")
				.trim()
				.split("\n")
				.slice(1)
				.map(row => {
					const [ui, helper, localLogin, pairedLogin] = row.split(",");
					return { ui, helper, localLogin, pairedLogin };
				});
			const providers = audit.map(({ helper }) => ({ id: helper, name: helper, available: true }));
			const host = fakeHost(providers);
			// The host lists the entire roster. On each click the session re-reads availability.
			// Keep the selected and next route available so the picker needn't rebuild every row per login.
			let available = providers;
			host.commandForTab.mockImplementation(async (_tabId, command) => ({
				type: "response",
				command: command.type,
				// End the simulated login without a credential so the next provider can be exercised in the same dialog.
				success: command.type !== "login",
				data: { providers: available },
			}));
			await mount(host, { device });
			await click('[data-wizard-category="omp"]');
			expect(
				Array.from(document.querySelectorAll("[data-provider-connect]"), row =>
					row.getAttribute("data-provider-connect"),
				).sort(),
			).toEqual(audit.map(row => row.ui));
			for (const [index, { ui }] of audit.entries()) {
				available = providers.slice(index, index + 2);
				await click(`[data-provider-connect="${ui}"]`);
				if (ui === "anthropic") await click("[data-claude-connect] button");
			}
			const commands = host.commandForTab.mock.calls
				.map(([, command]) => command)
				.filter(command => command.type === "login");
			expect(commands).toEqual(
				audit.map(row => ({ type: "login", providerId: device ? row.pairedLogin : row.localLogin })),
			);
			expect(host.tabs.spawn).toHaveBeenCalledExactlyOnceWith({
				tabId: pageTabId,
				kind: "chat",
				background: true,
				...(device ? { device } : { ompSignInAccountId: ompAccount.id }),
			});
		},
		45_000,
	);

	it.each(["google-gemini-cli", "google"])("starts the Gemini route %s inside OMP", async id => {
		const gemini = { id, name: "Gemini", available: true };
		const host = fakeHost([gemini]);
		await mount(host);
		await click('[data-wizard-category="omp"]');
		await click(`[data-provider-connect="${id}"]`);
		expect(signIn.start).toHaveBeenCalledExactlyOnceWith(gemini.id);
	});

	it("starts AI Ultra when the installed and running omp both advertise it", async () => {
		const host = fakeHost([ultra]);
		await mount(host);
		await click('[data-wizard-category="omp"]');
		await click('[data-provider-connect="google-ai-ultra"]');
		expect(signIn.start).toHaveBeenCalledWith("google-ai-ultra");
	});

	it.each([
		["ko", "다시 동의", "다시 시도"],
		["en", "grant access again", "Try again"],
	] as const)(
		"explains Google's missing refresh token in %s and retries in the same session",
		async (lang, hint, retry) => {
			await restoreProviderConnection();
			await loadLocale(lang);
			setLanguageOverride(lang);
			const host = fakeHost([ultra]);
			const answer = host.commandForTab.getMockImplementation()!;
			let first = true;
			host.commandForTab.mockImplementation(async (id, command) => {
				const reply = await answer(id, command);
				if (command.type !== "login" || !first) return reply;
				first = false;
				return {
					...reply,
					success: false,
					error: "Google did not return a refresh token; run /login google-ai-ultra to sign in again",
				};
			});
			const { onAdded } = await mount(host);
			await click('[data-wizard-category="omp"]');
			await click('[data-provider-connect="google-ai-ultra"]');
			expect(dialogText()).toContain(hint);
			expect(dialogText()).not.toContain("/login");
			expect(host.tabs.close).not.toHaveBeenCalled();
			const button = [...document.querySelectorAll<HTMLButtonElement>("[data-wizard-omp-login] button")].find(
				row => row.textContent === retry,
			);
			await act(async () => button!.click());
			expect(host.accounts.addOmp).toHaveBeenCalledOnce();
			expect(host.tabs.spawn).toHaveBeenCalledOnce();
			const attempt = [signInTab.tabId, { type: "login", providerId: ultra.id }];
			expect(
				host.commandForTab.mock.calls
					.filter(([, command]) => command.type === "login")
					.map(([id, command]) => [id, command]),
			).toEqual([attempt, attempt]);
			expect(onAdded).toHaveBeenCalledWith(ompAccount.id);
			expect(host.accounts.remove).not.toHaveBeenCalled();
		},
	);

	it.each([undefined, "mini"])(
		"uses the dialog's browser target on %s even when the focused tab is on the other computer",
		async device => {
			await restoreProviderConnection();
			const host = fakeHost([ultra]);
			const openExternal = vi.fn();
			Reflect.set(window.omp, "system", { openExternal });
			Reflect.set(window.omp, "ui", { respondExtensionUi: vi.fn() });
			const focused: SessionTab = {
				id: "focused",
				cwd: "/",
				status: "ready",
				kind: "chat",
				unreadDone: false,
				device: device ? undefined : "mini",
			};
			useTabsStore.setState({ tabs: [focused], activeTabId: focused.id });
			setFocusedSessionRuntime(focused.id);
			const pending = Promise.withResolvers<void>();
			const answer = host.commandForTab.getMockImplementation()!;
			host.commandForTab.mockImplementation(async (id, command) => {
				if (command.type === "login") await pending.promise;
				return answer(id, command);
			});
			await mount(host, { device });
			await click('[data-wizard-category="omp"]');
			await click('[data-provider-connect="google-ai-ultra"]');
			// The off-strip login session still owns its requests even when absent from the visible tab list.
			await act(async () => useTabsStore.setState({ tabs: [focused] }));
			const ui = sessionRuntimeStore<ExtensionUiStore>(signInTab.tabId, "extensionUi")!.getState();
			const url = "https://example.test/authorize";
			const launchUrl = "http://localhost:54545/launch";
			await act(async () => {
				ui.setSignInRelay({ listening: true });
				ui.pushRequest({ type: "extension_ui_request", id: "browser", method: "open_url", url, launchUrl });
			});
			const hint = document.querySelector("[data-remote-login-hint]");
			if (device) {
				expect(openExternal).not.toHaveBeenCalled();
				expect(hint?.textContent).toBe(
					translate("providerList.login.relayHint", { name: translate("remote.tab.unknownDevice") }),
				);
				await click("[data-wizard-omp-login] button");
				expect(openExternal).toHaveBeenCalledExactlyOnceWith(url);
			} else {
				expect(openExternal).toHaveBeenCalledExactlyOnceWith(launchUrl);
				expect(hint).toBeNull();
			}
			await act(async () => pending.resolve());
		},
	);

	it("closes a starting sign-in tab and ignores late readiness after the dialog closes", async () => {
		const host = fakeHost();
		host.tabs.spawn.mockResolvedValueOnce({ tabId: signInTab.tabId });
		await mount(host);
		await click('[data-wizard-category="omp"]');
		await click('[data-provider-connect="openai-codex"]');
		await act(async () => root?.unmount());
		root = null;
		expect(host.tabs.close).toHaveBeenCalledExactlyOnceWith(signInTab.tabId);
		expect(host.accounts.remove).toHaveBeenCalledExactlyOnceWith({ id: ompAccount.id });
		await act(async () => useTabsStore.getState().applyTabStatus(signInTab));
		expect(host.commandForTab).not.toHaveBeenCalled();
		expect(signIn.start).not.toHaveBeenCalled();
	});

	it.each([ompAccount.id, "other"])(
		"waits for the first local status and only signs into its own account (%s)",
		async accountId => {
			const host = fakeHost();
			host.tabs.spawn.mockResolvedValueOnce({ tabId: signInTab.tabId });
			await mount(host);
			await click('[data-wizard-category="omp"]');
			await click('[data-provider-connect="openai-codex"]');
			expect(host.commandForTab).not.toHaveBeenCalled();
			await act(async () => useTabsStore.getState().applyTabStatus({ ...signInTab, accountId }));
			if (accountId === ompAccount.id) {
				expect(host.commandForTab.mock.calls.map(([, command]) => command.type)).toEqual(["get_login_providers"]);
				expect(signIn.start).toHaveBeenCalledWith("openai-codex");
			} else {
				expect(host.commandForTab).not.toHaveBeenCalled();
				expect(host.tabs.close).toHaveBeenCalledWith(signInTab.tabId);
				expect(signIn.start).not.toHaveBeenCalled();
			}
		},
	);

	it("waits for a paired sign-in tab when spawn answers before its first status", async () => {
		await restoreProviderConnection();
		const host = fakeHost();
		host.tabs.spawn.mockResolvedValueOnce({ tabId: signInTab.tabId });
		await mount(host, { device: "mini" });
		await click('[data-wizard-category="omp"]');
		await click('[data-provider-connect="anthropic"]');
		expect(host.tabs.spawn).toHaveBeenCalledOnce();
		expect(host.commandForTab).not.toHaveBeenCalled();
		const status = { ...signInTab, device: "mini" };
		await act(async () => useTabsStore.getState().applyTabStatus({ ...status, status: "starting" }));
		expect(host.commandForTab).not.toHaveBeenCalled();
		await act(async () => useTabsStore.getState().applyTabStatus(status));
		expect(host.commandForTab.mock.calls.map(([tab, command]) => [tab, command.type])).toEqual([
			[signInTab.tabId, "set_model"],
			[signInTab.tabId, "get_login_providers"],
		]);
		expect(document.querySelector("[data-claude-connect]")?.textContent).toContain("Sign in with your subscription");
	});

	it("gives focus back to the picked provider when the dialog its pick opened closes", async () => {
		await restoreProviderConnection();
		// The browser's rule: a control that goes off or away loses focus to the page.
		let focused: HTMLElement | null = null;
		const active = () => {
			if (!focused?.isConnected || focused.hasAttribute("disabled")) focused = null;
			return focused ?? document.body;
		};
		Object.defineProperty(document, "activeElement", { configurable: true, get: active });
		const focus = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			if (!this.hasAttribute("disabled")) focused = this;
		});
		try {
			const host = fakeHost();
			const answer = host.commandForTab.getMockImplementation()!;
			let release = () => {};
			host.commandForTab.mockImplementation(async (id, command) => {
				if (command.type === "get_login_providers") await new Promise<void>(resolve => (release = resolve));
				return answer(id, command);
			});
			host.tabs.spawn.mockImplementation(async () => {
				useTabsStore.getState().applyTabStatus(signInTab);
				return { tabId: signInTab.tabId };
			});
			await mount(host);
			await click('[data-wizard-category="omp"]');
			const provider = () => document.querySelector<HTMLElement>('[data-provider-connect="anthropic"]')!;
			// The first pick makes the account and its session, the next one finds both.
			for (const pick of ["first", "second"]) {
				provider().focus();
				await click('[data-provider-connect="anthropic"]');
				expect(active() === document.body, pick).toBe(true);
				await act(async () => release());
				await act(async () => {});
				const chooser = document.querySelector("[data-claude-connect]");
				expect(chooser?.closest('[role="dialog"]')?.contains(active()), pick).toBe(true);
				const buttons = chooser!.querySelectorAll("button");
				await act(async () => buttons[buttons.length - 1]!.click());
				await act(async () => {});
				expect(active() === provider(), pick).toBe(true);
			}
		} finally {
			focus.mockRestore();
			Reflect.deleteProperty(document, "activeElement");
		}
	});

	it("runs a paired computer's sign-in in a session on that computer", async () => {
		const host = fakeHost();
		useTabsStore.setState({
			tabs: [{ id: "tab-mini", cwd: "/", status: "ready", kind: "chat", device: "mini" } as SessionTab],
			activeTabId: "tab-mini",
		});
		setFocusedSessionRuntime("tab-mini");
		const verify = vi.fn(() => new Promise<never>(() => {}));
		const accountTarget = vi.fn(() => ({ accounts: { verify } }));
		Reflect.set(window.omp, "accountTarget", accountTarget);
		const { onClose } = await mount(host, { deviceName: "Mac mini", device: "mini" });
		await click('[data-wizard-category="omp"]');
		await click('[data-provider-connect="openai-codex"]');

		expect(host.tabs.spawn).toHaveBeenCalledWith({
			tabId: pageTabId,
			kind: "chat",
			background: true,
			device: "mini",
		});
		expect(host.tabs.setSelection).not.toHaveBeenCalled();
		expect(host.commandForTab.mock.calls[0]?.[1]).toEqual({
			type: "set_model",
			provider: "anthropic",
			accountId: "acct_omp_new",
			modelId: "claude-sonnet-5-5",
			subProvider: "anthropic",
		});
		expect(signIn.start).toHaveBeenCalledWith("openai-codex");
		await act(async () => signIn.connected?.("openai-codex"));
		expect(onClose).toHaveBeenCalled();
		expect(accountTarget).toHaveBeenCalledWith("mini");
		expect(verify).toHaveBeenCalledWith({ id: ompAccount.id, modelsOnly: true });
		expect(host.accounts.verify).not.toHaveBeenCalled();
	});
});
