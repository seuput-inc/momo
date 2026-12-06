import { describe, expect, it } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import { cliEntry } from "../../../test-support/usage-overview";
import { statusBadgeMeta } from "./AccountCard";

const t = (key: string) => key;

function claude(state: RegisteredAccount["status"]["state"]): RegisteredAccount {
	return {
		id: "acc_claude",
		kind: "provider_cli",
		backend: { kind: "provider_cli", provider: "claude_code" },
		label: "Claude",
		enabled: true,
		identity: null,
		storage: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [],
		status: { state } as RegisteredAccount["status"],
		createdAtMs: 1,
		updatedAtMs: 1,
		lastVerifiedAtMs: 1,
	};
}

describe("statusBadgeMeta", () => {
	it("never shows Ready beside a usage read that found the sign-in expired", () => {
		const expired = cliEntry("acc_claude", "Claude", [], { state: { state: "auth_expired" } });
		expect(statusBadgeMeta(claude("ready"), t, [expired])).toEqual({
			variant: "warning",
			label: "accounts.status.signInExpired",
		});
		// Another account's expired read, or a read that only failed, leaves it ready.
		const other = { ...expired, key: "acc_other", accountId: "acc_other" };
		const failed = cliEntry("acc_claude", "Claude", [], { state: { state: "refresh_failed", message: "timeout" } });
		for (const entries of [undefined, [other], [failed]])
			expect(statusBadgeMeta(claude("ready"), t, entries)).toEqual({
				variant: "success",
				label: "accounts.status.ready",
			});
		// The core marked it itself: a sign-in is asked for.
		expect(statusBadgeMeta(claude("needs_auth"), t, [expired]).label).toBe("accounts.status.needsAuth");
	});
});
