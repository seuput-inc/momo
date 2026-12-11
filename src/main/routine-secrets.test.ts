import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { KEYCHAIN_WOULD_ASK } from "../shared/keychain";
import { adoptLegacyRoutineSecrets, type RoutineSecretsCore } from "./routine-secrets";
import type { SecretBox } from "./secret-files";

let dir: string;
afterEach(() => rmSync(dir, { recursive: true, force: true }));

/** A keystore that "encrypts" by reversing the text; `UNREADABLE` never decrypts. */
function box(options: { blocked?: boolean } = {}): SecretBox & { decrypt: ReturnType<typeof vi.fn> } {
	return {
		available: () => true,
		blocked: () => (options.blocked ? KEYCHAIN_WOULD_ASK : null),
		encrypt: text => Buffer.from([...text].reverse().join("")),
		decrypt: vi.fn((data: Buffer) => {
			const text = data.toString();
			if (text === "UNREADABLE") throw new Error("bad");
			return [...text].reverse().join("");
		}),
	};
}

function sealed(store: string, id: string, text: string): void {
	mkdirSync(join(dir, store), { recursive: true });
	writeFileSync(join(dir, store, `${id}.bin`), Buffer.from(text).toString("base64"));
}

describe("adoptLegacyRoutineSecrets", () => {
	it("hands every file it can read to the core, and an undecryptable one as null", async () => {
		dir = mkdtempSync(join(tmpdir(), "routine-secrets-"));
		sealed("mail-accounts", "acc-1", "terces");
		sealed("bot-connectors", "slack-0123456789abcdef-bot", "UNREADABLE");
		const core = vi.fn<RoutineSecretsCore>(async () => ({ adopted: 1 }));
		expect(await adoptLegacyRoutineSecrets(dir, box(), core)).toBe(2);
		expect(core.mock.calls).toEqual([
			[
				"routines.adoptLegacySecrets",
				{ userData: dir, store: "mail", secrets: [{ id: "acc-1", secret: "secret" }] },
			],
			[
				"routines.adoptLegacySecrets",
				{ userData: dir, store: "connectors", secrets: [{ id: "slack-0123456789abcdef-bot", secret: null }] },
			],
		]);
	});

	it("touches no keystore without a file, and leaves every file when the keystore would ask", async () => {
		dir = mkdtempSync(join(tmpdir(), "routine-secrets-"));
		const core = vi.fn<RoutineSecretsCore>(async () => null);
		const empty = box();
		expect(await adoptLegacyRoutineSecrets(dir, empty, core)).toBe(0);
		expect(empty.decrypt).not.toHaveBeenCalled();
		sealed("trackers", "linear-AAAAAAAAAAAAAAAAAAAAAAAA", "nekot");
		const asking = box({ blocked: true });
		expect(await adoptLegacyRoutineSecrets(dir, asking, core)).toBe(0);
		expect(asking.decrypt).not.toHaveBeenCalled();
		expect(core).not.toHaveBeenCalled();
	});

	it("logs a core that refused and goes on with the next store", async () => {
		dir = mkdtempSync(join(tmpdir(), "routine-secrets-"));
		sealed("mail-accounts", "acc-1", "a");
		sealed("trackers", "jira-AAAAAAAAAAAAAAAAAAAAAAAA", "b");
		const core = vi.fn<RoutineSecretsCore>(async (_method, params) => {
			if (params.store === "mail") throw new Error("vault locked");
		});
		const log = vi.fn();
		expect(await adoptLegacyRoutineSecrets(dir, box(), core, log)).toBe(1);
		expect(log).toHaveBeenCalledWith("The mail secrets did not move to the vault: vault locked");
	});
});
