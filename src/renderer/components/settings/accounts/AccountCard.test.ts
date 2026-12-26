import { describe, expect, it } from "vitest";
import type { RegisteredAccount } from "../../../../shared/accounts";
import { cliEntry } from "../../../test-support/usage-overview";
import { statusBadgeMeta } from "./AccountCard";

const t = (key: string) => key;

function claude(status: RegisteredAccount["status"] = { state: "ready" }): RegisteredAccount {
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
		status,
		createdAtMs: 1,
		updatedAtMs: 1,
		lastVerifiedAtMs: 1,
	};
}

describe("statusBadgeMeta", () => {
	it("shows an expired sign-in while the account snapshot still says ready", () => {
		const expired = cliEntry("acc_claude", "Claude", [], { state: { state: "auth_expired" } });
		expect(statusBadgeMeta(claude(), t, [expired])).toEqual({
			variant: "warning",
			label: "accounts.status.signInExpired",
		});
		expect(statusBadgeMeta(claude({ state: "needs_auth" }), t, [expired])).toEqual({
			variant: "warning",
			label: "accounts.status.needsAuth",
		});
	});

	it("omits the ready badge even when another account expired or the usage read failed", () => {
		const other = cliEntry("acc_other", "Other", [], { state: { state: "auth_expired" } });
		const failed = cliEntry("acc_claude", "Claude", [], { state: { state: "refresh_failed", message: "timeout" } });
		for (const entries of [undefined, [other], [failed]]) expect(statusBadgeMeta(claude(), t, entries)).toBeNull();
	});

	it("keeps missing CLI, error and disabled badges", () => {
		expect(statusBadgeMeta(claude({ state: "binary_missing" }), t)).toEqual({
			variant: "warning",
			label: "accounts.status.binaryMissing",
		});
		expect(statusBadgeMeta(claude({ state: "error", message: "Unavailable" }), t)).toEqual({
			variant: "error",
			label: "accounts.status.error",
		});
		expect(statusBadgeMeta({ ...claude(), enabled: false }, t)).toEqual({
			variant: "default",
			label: "accounts.status.disabled",
		});
	});
});
