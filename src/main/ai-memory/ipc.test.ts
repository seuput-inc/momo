import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { prepareShellPolicyFixture, type ShellPolicyFixture, shellPolicyFixture } from "../shell-policy-test-rig";
import { type AiMemoryIpcDeps, aiMemoryOsHandlers } from "./ipc";

// What the core refuses before it asks (a console that is not loopback http, no token yet, no data folder yet) is
// pinned by `crates/services/src/aimemory/ipc.rs`' tests; these are the effects main still makes.
function setup() {
	const deps = {
		openExternal: vi.fn(async (_url: string) => {}),
		openPath: vi.fn(async (_path: string) => ""),
		copyPassword: vi.fn<(text: string) => Promise<void>>(),
	} satisfies AiMemoryIpcDeps;
	const handlers = aiMemoryOsHandlers(deps);
	return {
		deps,
		actions: {
			openWeb: (url = "http://127.0.0.1:49374/web") => handlers.openExternal({ args: [url] }),
			copyWebPassword: (token = "tok") => handlers.copyPassword({ args: [token] }),
			revealData: (dir = "/data/ai-memory") => handlers.openPath({ args: [dir] }),
		},
	};
}

describe("ai-memory OS action port handlers", () => {
	describe("open-web", () => {
		it("opens the address the core checked", async () => {
			const { deps, actions } = setup();
			await actions.openWeb();
			expect(deps.openExternal).toHaveBeenCalledWith("http://127.0.0.1:49374/web");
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
	});

	describe("reveal-data", () => {
		it("opens the data dir and answers the shell's failure text for the core to refuse with", async () => {
			const { deps, actions } = setup();
			expect(await actions.revealData()).toBe("");
			expect(deps.openPath).toHaveBeenCalledWith("/data/ai-memory");
			deps.openPath.mockResolvedValueOnce("no such folder");
			expect(await actions.revealData()).toBe("no such folder");
		});
	});
});
