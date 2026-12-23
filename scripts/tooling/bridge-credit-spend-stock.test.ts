import { existsSync } from "node:fs";
import { expect, it } from "vitest";
import { INSTALLED_OMP, runBridgeProbe } from "./test-bridge-probe";

it.skipIf(!existsSync(INSTALLED_OMP))(
	"attributes Claude overage to the signer even after rotation, falling back to the active login on older omp",
	() => {
		const result = runBridgeProbe(
			`import { install } from "./credit-spend";
			import { readFileSync } from "node:fs";
			import { join } from "node:path";
			export default function (pi) {
				install(pi);
				const signers = [];
				pi.on("after_provider_response", event => { signers.push("credentialId" in event ? event.credentialId : "legacy"); });
				pi.on("session_start", async () => {
					const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID).session;
					const auth = session.modelRegistry.authStorage;
					auth.oauth.accounts = () => [{ credentialId: 8, active: true }];
					const model = { ...session.model, provider: "anthropic", id: "claude-test" };
					const headers = {
						"anthropic-ratelimit-unified-overage-in-use": "true",
						"anthropic-ratelimit-unified-representative-claim": "five_hour",
					};
					await session.extensionRunner.emitAfterProviderResponse({ status: 200, headers, credentialId: 7 }, model);
					const file = join(process.env.PI_CODING_AGENT_DIR, "momo-credit-limits.json");
					const ledger = () => Object.keys(JSON.parse(readFileSync(file, "utf8"))).map(key => key.split("\\0"));
					const first = ledger();
					headers["anthropic-ratelimit-unified-representative-claim"] = "seven_day_sonnet";
					await session.extensionRunner.emitAfterProviderResponse({ status: 200, headers }, model);
					console.error("LIMITS=" + JSON.stringify({ signers, first, all: ledger() }));
					process.exit(0);
				});
			}`,
			"LIMITS",
			{ MOMO_CREDIT_SPEND: "0" },
		);
		// Older runners omit credentialId from the event even when supplied to the emitter.
		const legacy = Array.isArray(result.signers) && result.signers[0] === "legacy";
		expect(result.signers).toEqual(legacy ? ["legacy", "legacy"] : [7, null]);
		const key = ["anthropic", legacy ? "8" : "7"];
		expect(result.first).toEqual([key]);
		expect(result.all).toEqual(legacy ? [key, ["anthropic", "8", "claude-test"]] : [key]);
	},
	150_000,
);
