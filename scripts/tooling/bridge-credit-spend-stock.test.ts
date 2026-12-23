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
				pi.on("after_provider_response", event => { signers.push(event.credentialId); });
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
		const [signer] = result.signers as (number | null)[];
		const key = ["anthropic", String(signer ?? 8)];
		expect(result.first).toEqual([key]);
		expect(result.all).toEqual([key, ["anthropic", "8", "claude-test"]]);
	},
	150_000,
);
