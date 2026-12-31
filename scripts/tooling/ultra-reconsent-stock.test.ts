import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { bunBin } from "../test-bun";
import { INSTALLED_OMP, stockFixtureEnv, stockSource } from "./test-bridge-probe";

// F10. The Rust store plants a one-use seed in the new profile. Stock must
// read it without a login hint and overwrite it on a new failure, even when
// the provider gives no email. No provider or account database is involved.
it.skipIf(!existsSync(INSTALLED_OMP))("distinguishes the isolated Ultra seed from a new stock request", () => {
	const source = stockSource("pi-ai", join("registry", "oauth", "google-ai-ultra-consent.ts"));
	expect(source).not.toBeNull();
	const home = mkdtempSync(join(tmpdir(), "ultra-consent-"));
	const agent = join(home, "agent");
	mkdirSync(agent);
	const marker = join(agent, "google-ai-ultra-reconsent.json");
	writeFileSync(marker, "{}\n", { mode: 0o600 });
	const script = `
		import * as consent from ${JSON.stringify(source)};
		const marker = ${JSON.stringify(marker)};
		const seed = await consent.readGoogleAiUltraReconsent();
		await consent.requestGoogleAiUltraReconsent();
		const empty = await Bun.file(marker).text();
		await consent.requestGoogleAiUltraReconsent("fixture@example.invalid");
		const named = await Bun.file(marker).text();
		await consent.clearGoogleAiUltraReconsent();
		console.log(JSON.stringify({ seed, empty, named }));
	`;
	const reply = execFileSync(bunBin(), ["-e", script], {
		cwd: home,
		env: stockFixtureEnv(home),
		encoding: "utf8",
		timeout: 30_000,
	});
	expect(JSON.parse(reply)).toEqual({ seed: {}, empty: "{}", named: '{"email":"fixture@example.invalid"}' });
	expect(existsSync(marker)).toBe(false);
});
