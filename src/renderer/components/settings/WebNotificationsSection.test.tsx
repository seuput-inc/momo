/**
 * The web page's Settings › Mobile web: this device's notification controls and the install guidance. The
 * real `PushClient` runs over a fake browser (permission, push manager, `/api/push`), so a click goes the whole
 * way: the permission prompt first, the subscription, the host's state back into the switches.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DEFAULT_WEB_GRANTS, type WebPermission } from "../../../shared/web-protocol";
import type { WebPushRequest, WebPushStateResponse } from "../../../shared/web-push";
import { I18nProvider, translate } from "../../lib/i18n";
import { useToastStore } from "../../stores/toast";
import { fakeMobileWeb, mobileWebState, webDevice } from "../../test-support/mobile-web";
import { type InstallEnvironment, InstallPrompt, installGuidance } from "../../web/install";
import { linkLog } from "../../web/link-log";
import { PushClient, type PushEnv, type PushPermission, type PushSubscriptionLike } from "../../web/push-client";
import { setWebPwa, type WebPwa } from "../../web/pwa";
import { setWebRuntime, type WebRuntime } from "../../web/runtime";
import { MobileWebSection } from "./MobileWebSection";
import { WebNotificationsSection } from "./WebNotificationsSection";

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

const KEY = "BAEC-w_-";
const KEY_BYTES = new Uint8Array([4, 1, 2, 251, 15, 254]);
const JSON_SUB = { endpoint: "https://push.example/x", keys: { p256dh: "p", auth: "a" } };
const IPHONE = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 Mobile Safari";

interface Setup {
	pwa: WebPwa;
	asked: string[];
	posts: WebPushRequest[];
}

function build(
	options: {
		permission?: PushPermission;
		asked?: PushPermission;
		host?: Partial<WebPushStateResponse>;
		local?: boolean;
		env?: Partial<PushEnv>;
		install?: Partial<InstallEnvironment>;
	} = {},
): Setup {
	let permission: PushPermission = options.permission ?? "default";
	let subscription: PushSubscriptionLike | null = options.local
		? {
				endpoint: JSON_SUB.endpoint,
				options: { applicationServerKey: KEY_BYTES.buffer as ArrayBuffer },
				toJSON: () => JSON_SUB,
				unsubscribe: async () => true,
			}
		: null;
	let host: WebPushStateResponse = {
		publicKey: KEY,
		subscribed: false,
		hideContent: false,
		categories: ["completion", "error", "ask"],
		...options.host,
	};
	const asked: string[] = [];
	const posts: WebPushRequest[] = [];
	const env: PushEnv = {
		fetch: async (_input, init) => {
			if (typeof init?.body === "string") {
				const body = JSON.parse(init.body) as WebPushRequest;
				posts.push(body);
				host = {
					...host,
					subscribed: body.subscription === undefined ? host.subscribed : body.subscription !== null,
					hideContent: body.hideContent ?? host.hideContent,
					categories: body.categories ?? host.categories,
				};
			}
			return Response.json(host);
		},
		isSecureContext: true,
		needsInstall: false,
		supported: true,
		hostPush: () => true,
		permission: () => permission,
		requestPermission: async () => {
			asked.push("permission");
			permission = options.asked ?? "granted";
			return permission;
		},
		pushManager: async () => ({
			getSubscription: async () => subscription,
			subscribe: async () => {
				subscription = {
					endpoint: JSON_SUB.endpoint,
					options: { applicationServerKey: KEY_BYTES.buffer as ArrayBuffer },
					toJSON: () => JSON_SUB,
					unsubscribe: async () => true,
				};
				return subscription;
			},
		}),
		...options.env,
	};
	const target = { addEventListener: () => undefined };
	const install = new InstallPrompt(target);
	const environment = (): InstallEnvironment => ({
		userAgent: "Mozilla/5.0 (Macintosh)",
		platform: "MacIntel",
		maxTouchPoints: 0,
		standalone: false,
		...options.install,
	});
	const pwa: WebPwa = {
		push: new PushClient(env),
		install,
		environment,
		guidance: () =>
			installGuidance(environment(), { promptAvailable: install.available, installed: install.installed }),
		update: null,
	};
	return { pwa, asked, posts };
}

const roots: Root[] = [];

async function mount(node: React.ReactNode): Promise<void> {
	const root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root.render(<I18nProvider>{node}</I18nProvider>);
	});
	await act(async () => {
		await Promise.resolve();
	});
	roots.push(root);
}

afterEach(async () => {
	for (const root of roots) {
		await act(async () => {
			root.unmount();
		});
	}
	roots.length = 0;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useToastStore.setState({ toasts: [] });
	vi.clearAllMocks();
});

const q = (selector: string) => document.body.querySelector(selector);

async function press(selector: string): Promise<void> {
	const button = q(selector) as HTMLButtonElement | null;
	expect(button, selector).not.toBeNull();
	await act(async () => {
		button?.click();
	});
}

const switchOf = (id: string) => q(`#${id} [role="switch"]`) as HTMLButtonElement | null;

describe("WebNotificationsSection", () => {
	it("turns notifications on from the click: permission first, then the subscription reaches the host", async () => {
		const { pwa, asked, posts } = build();
		await mount(<WebNotificationsSection pwa={pwa} />);
		expect(q('[data-web-push-state="off"]')).not.toBeNull();
		expect(switchOf("settings-web-push-hide")).toBeNull();
		await press("[data-web-push-enable]");
		expect(asked).toEqual(["permission"]);
		expect(posts).toEqual([{ subscription: JSON_SUB }]);
		expect(q('[data-web-push-state="on"]')).not.toBeNull();
		expect(switchOf("settings-web-push-hide")).not.toBeNull();
		expect(q("[data-web-push-disable]")).not.toBeNull();
	});

	it("saves hide-content and a category switch, and turns notifications off", async () => {
		const { pwa, posts } = build({ permission: "granted", local: true, host: { subscribed: true } });
		await mount(<WebNotificationsSection pwa={pwa} />);
		expect(q('[data-web-push-state="on"]')).not.toBeNull();
		await act(async () => {
			switchOf("settings-web-push-hide")?.click();
		});
		expect(posts.at(-1)).toEqual({ hideContent: true });
		expect(switchOf("settings-web-push-hide")?.getAttribute("aria-checked")).toBe("true");
		await act(async () => {
			switchOf("settings-web-push-error")?.click();
		});
		expect(posts.at(-1)).toEqual({ categories: ["completion", "ask"] });
		expect(switchOf("settings-web-push-error")?.getAttribute("aria-checked")).toBe("false");
		await press("[data-web-push-disable]");
		expect(posts.at(-1)).toEqual({ subscription: null });
		expect(q('[data-web-push-state="off"]')).not.toBeNull();
	});

	it("sends this device a test push and says what became of it", async () => {
		const testPush = vi.fn(async () => "gone" as const);
		Object.assign(window, { omp: { system: { testPush } } });
		const { pwa } = build({ permission: "granted", local: true, host: { subscribed: true } });
		await mount(<WebNotificationsSection pwa={pwa} />);
		await press("[data-web-push-test]");
		expect(testPush).toHaveBeenCalledTimes(1);
		expect(q("[data-web-push-test-result]")?.textContent).toBe(translate("web.push.test.gone"));
	});

	it("lists this page's link events newest first in the closed Connection fold, with what to check", async () => {
		linkLog.note("dropped", undefined, 1000);
		linkLog.note("reloaded", "update", 2000);
		const { pwa } = build();
		await mount(<WebNotificationsSection pwa={pwa} />);
		expect(q("[data-settings-advanced]")?.hasAttribute("open")).toBe(false);
		const kinds = [...document.body.querySelectorAll("[data-link-event]")].map(item =>
			item.getAttribute("data-link-event"),
		);
		expect(kinds).toEqual(["reloaded", "dropped"]);
		expect(q("[data-web-link-log]")?.textContent).toContain(translate("web.link.help.ios"));
	});

	it("says the permission is blocked and keeps the button off", async () => {
		const { pwa, asked } = build({ permission: "denied" });
		await mount(<WebNotificationsSection pwa={pwa} />);
		expect(q("[data-web-push-denied]")?.textContent).toBe(translate("web.push.denied"));
		expect((q("[data-web-push-enable]") as HTMLButtonElement | null)?.disabled).toBe(true);
		expect(asked).toEqual([]);
	});

	it("shows the reason push is unavailable instead of controls", async () => {
		for (const [override, key] of [
			[{ isSecureContext: false }, "web.push.insecure"],
			[{ supported: false }, "web.push.unsupported"],
			[{ hostPush: () => false }, "web.push.hostOff"],
		] as const) {
			const { pwa } = build({ env: override });
			await mount(<WebNotificationsSection pwa={pwa} />);
			expect(document.body.textContent).toContain(translate(key));
			expect(q("[data-web-push-enable]")).toBeNull();
			await act(async () => {
				roots.pop()?.unmount();
			});
			while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
		}
	});

	it("tells iOS Safari users to add the page to the Home Screen (Share › Add to Home Screen)", async () => {
		const { pwa } = build({
			env: { needsInstall: true },
			install: { userAgent: IPHONE, platform: "iPhone", maxTouchPoints: 5 },
		});
		await mount(<WebNotificationsSection pwa={pwa} />);
		expect(q('[data-web-push-state="needs-install"]')).not.toBeNull();
		expect(document.body.textContent).toContain(translate("web.push.needsInstall"));
		expect(q('[data-web-install="ios-share"]')).not.toBeNull();
		expect(q("[data-web-install-steps]")?.textContent).toContain(translate("web.install.ios2"));
		expect(q("[data-web-push-enable]")).toBeNull();
	});

	it("gives Samsung Internet and Firefox on Android their menu steps", async () => {
		const samsung = build({
			install: {
				userAgent:
					"Mozilla/5.0 (Linux; Android 14; SM-S918B) AppleWebKit/537.36 SamsungBrowser/25.0 Mobile Safari/537.36",
				platform: "Linux armv81",
			},
		});
		await mount(<WebNotificationsSection pwa={samsung.pwa} />);
		expect(q('[data-web-install="samsung-menu"]')).not.toBeNull();
		expect(q("[data-web-install-steps]")?.textContent).toContain(translate("web.install.samsung2"));
		await act(async () => {
			roots.pop()?.unmount();
		});
		while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
		const firefox = build({
			install: {
				userAgent: "Mozilla/5.0 (Android 14; Mobile; rv:125.0) Gecko/125.0 Firefox/125.0",
				platform: "Linux armv81",
			},
		});
		await mount(<WebNotificationsSection pwa={firefox.pwa} />);
		expect(q('[data-web-install="firefox-menu"]')).not.toBeNull();
		expect(q("[data-web-install-steps]")?.textContent).toContain(translate("web.install.firefox2"));
	});

	it("shows no install group once the app runs standalone, nor on desktop", async () => {
		const standalone = build({ install: { standalone: true } });
		await mount(<WebNotificationsSection pwa={standalone.pwa} />);
		expect(q("[data-web-install]")).toBeNull();
		expect(document.body.textContent).not.toContain(translate("web.install.title"));
		await act(async () => {
			roots.pop()?.unmount();
		});
		while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
		await mount(<WebNotificationsSection pwa={build().pwa} />);
		expect(q("[data-web-install]")).toBeNull();
	});
});

describe("MobileWebSection on the web page", () => {
	afterEach(() => {
		setWebRuntime(null as unknown as WebRuntime);
		delete (window as unknown as { omp?: unknown }).omp;
	});

	function pageWith(grants: readonly WebPermission[]) {
		const { pwa } = build();
		setWebPwa(pwa);
		setWebRuntime({ grants: () => grants } as unknown as WebRuntime);
		const fake = fakeMobileWeb(mobileWebState({ enabled: true }), [webDevice()]);
		Object.assign(window as unknown as Record<string, unknown>, {
			omp: { mobileWeb: fake.api, system: { openExternal: vi.fn(async () => {}) } },
		});
		return fake;
	}

	it("adds the computer's pairing section under the device's own controls with the default grants (item 216)", async () => {
		const fake = pageWith(DEFAULT_WEB_GRANTS);
		await mount(<MobileWebSection />);
		expect(q("[data-web-device-section]")).not.toBeNull();
		expect(q("[data-mobile-web-section]")).not.toBeNull();
		expect(fake.api.devices.list).toHaveBeenCalled();
	});

	it("shows only the device's own controls on a page a person narrowed to no pairing-admin", async () => {
		const fake = pageWith(DEFAULT_WEB_GRANTS.filter(permission => permission !== "pairing-admin"));
		await mount(<MobileWebSection />);
		expect(q("[data-web-device-section]")).not.toBeNull();
		expect(q("[data-mobile-web-section]")).toBeNull();
		expect(fake.api.getState).not.toHaveBeenCalled();
	});
});
