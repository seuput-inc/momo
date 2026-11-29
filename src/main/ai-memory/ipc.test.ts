import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { AiMemoryState } from "../../shared/ai-memory";
import { prepareShellPolicyFixture, type ShellPolicyFixture, shellPolicyFixture } from "../shell-policy-test-rig";
import { type AiMemoryIpcDeps, createAiMemoryOsActions } from "./ipc";

type Service = Parameters<typeof createAiMemoryOsActions>[0];

function setup(webUrl: string | null = "http://127.0.0.1:49374/web") {
	const service = {
		state: vi.fn(() => ({ webUrl, dataDir: "/data/ai-memory" }) as AiMemoryState),
		token: vi.fn(async () => "tok" as string | null),
	} satisfies Service;
	const deps = {
		openExternal: vi.fn(async (_url: string) => {}),
		openPath: vi.fn(async (_path: string) => ""),
		copyPassword: vi.fn<(text: string) => Promise<void>>(),
	} satisfies AiMemoryIpcDeps;
	const actions = createAiMemoryOsActions(service, deps);
	return { service, deps, actions };
}

describe("ai-memory OS action port handlers", () => {
	describe("open-web", () => {
		it("opens the loopback console", async () => {
			const { deps, actions } = setup("http://127.0.0.1:49374/web");
			await actions.openWeb();
			expect(deps.openExternal).toHaveBeenCalledWith("http://127.0.0.1:49374/web");
			const localhost = setup("http://localhost:1/web");
			await localhost.actions.openWeb();
			expect(localhost.deps.openExternal).toHaveBeenCalledOnce();
		});

		it("refuses a non-loopback host, a non-http scheme, and a missing URL", async () => {
			for (const url of [
				"http://192.168.1.5:49374/web",
				"http://example.com/web",
				"https://127.0.0.1:49374/web",
				"file:///etc/passwd",
				"http://127.0.0.1.evil.test/web",
			]) {
				const { deps, actions } = setup(url);
				await expect(actions.openWeb()).rejects.toThrow("Refusing to open a non-local address");
				expect(deps.openExternal).not.toHaveBeenCalled();
			}
			await expect(setup(null).actions.openWeb()).rejects.toThrow("Memory is not running");
		});
	});

	describe("copy-web-password", () => {
		let fixture: ShellPolicyFixture;
		beforeAll(prepareShellPolicyFixture, 180_000);
		beforeEach(async () => {
			fixture = await shellPolicyFixture();
		});
		afterEach(async () => {
			await fixture?.close();
		});

		function copySetup() {
			const rig = setup();
			rig.deps.copyPassword.mockImplementation(text => fixture.call<void>("clipboard.writePassword", { text }));
			return {
				...rig,
				clipboard: () => fixture.call<string>("clipboard.read"),
				advance: (ms: number) => fixture.call("clipboard.advance", { ms }),
			};
		}

		it("puts the token on the clipboard and clears it after the timeout when unchanged", async () => {
			const { actions, clipboard, advance } = copySetup();
			await actions.copyWebPassword();
			expect(await clipboard()).toBe("tok");
			await advance(59_000);
			expect(await clipboard()).toBe("tok");
			await advance(1_000);
			expect(await clipboard()).toBe("");
		});

		it.each(["something the user copied", "tok"])("leaves another app's copy of %j alone", async text => {
			const { actions, clipboard, advance } = copySetup();
			await actions.copyWebPassword();
			await fixture.call("clipboard.replace", { text });
			await advance(120_000);
			expect(await clipboard()).toBe(text);
		});

		it("gives a second copy of the same password its full lifetime", async () => {
			const { actions, clipboard, advance } = copySetup();
			await actions.copyWebPassword();
			await advance(59_000);
			await actions.copyWebPassword();
			await advance(1_000);
			expect(await clipboard()).toBe("tok");
			await advance(59_000);
			expect(await clipboard()).toBe("");
		});

		it("refuses while there is no token yet and writes nothing", async () => {
			const { service, actions, clipboard } = copySetup();
			service.token.mockResolvedValueOnce(null);
			await expect(actions.copyWebPassword()).rejects.toThrow("Memory has no token yet");
			expect(await clipboard()).toBe("");
		});
	});

	describe("reveal-data", () => {
		it("opens the data dir and turns a failure string into an error", async () => {
			const { deps, actions } = setup();
			await actions.revealData();
			expect(deps.openPath).toHaveBeenCalledWith("/data/ai-memory");
			deps.openPath.mockResolvedValueOnce("no such folder");
			await expect(actions.revealData()).rejects.toThrow("no such folder");
		});
	});
});
