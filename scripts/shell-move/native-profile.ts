// bun native-profile.ts <port> [read|write|quit|shots <conversation> <language> <token>|keys <key>...]: the Tauri page of the moved profile through its WebDriver.
// `read` also reports the Settings preference and the seeded conversation through window.omp (seed-state.ts); `keys` says which
// of the named Local Storage keys the page holds (webkit-store-mac.sh).
import assert from "node:assert/strict";
import { writeFileSync } from "node:fs";
import { Driver, until } from "../tauri-native-smoke";
import { FIND_SEED_SESSION, PNG_MAGIC, takeSeedShots } from "./seed-state";

const port = Number(process.argv[2]);
const mode = process.argv[3] ?? "read";
assert(Number.isInteger(port) && port >= 1024 && port <= 65535);
assert(["read", "write", "quit", "shots", "keys"].includes(mode));
const driver = new Driver(port);
const alive = new Promise<never>(() => undefined);
await until(
	"Native migration WebDriver",
	async () => {
		try {
			const state = await driver.request("GET", "/status");
			return state !== null && typeof state === "object" && "ready" in state && state.ready === true;
		} catch (error) {
			if (
				error instanceof Error &&
				"code" in error &&
				["ECONNREFUSED", "ConnectionRefused"].includes(String(error.code))
			)
				return false;
			throw error;
		}
	},
	alive,
);
await driver.connect();
await until(
	"Native migration preload",
	async () => (await driver.evaluate("typeof window.omp?.updater?.authInfo === 'function'")) === true,
	alive,
);
if (mode === "shots") {
	const [conversation, language, token] = process.argv.slice(4);
	assert(conversation && language && token, "shots needs three files");
	const screenshot = async (file: string): Promise<void> => {
		const base64 = await driver.command("GET", "/screenshot");
		assert(typeof base64 === "string");
		const png = Buffer.from(base64, "base64");
		assert(png.subarray(0, 8).equals(PNG_MAGIC), "the native screenshot was not a PNG");
		writeFileSync(file, png);
	};
	const taken = await takeSeedShots(
		{ evaluate: expression => driver.evaluate(expression), screenshot },
		{ conversation, language, token },
	);
	console.log(JSON.stringify({ shots: [conversation, language, token], taken }));
} else if (mode === "keys") {
	const keys = process.argv.slice(4);
	assert(keys.length > 0, "keys needs at least one key");
	const observed = await driver.evaluate(
		`({href:location.href,length:localStorage.length,present:Object.fromEntries(${JSON.stringify(keys)}.map(k=>[k,localStorage.getItem(k)!==null]))})`,
	);
	console.log(JSON.stringify(observed));
} else if (mode === "quit") {
	await driver.evaluate("(setTimeout(()=>window.omp.app.quit(),0),true)");
	console.log(JSON.stringify({ quit: "requested", transport: "native-webdriver" }));
} else {
	if (mode === "write") {
		await driver.evaluate("(localStorage.setItem('momo.seed.afterMigration','Tauri 저장 후 다시 열기 ✓'),true)");
	}
	const observed = await driver.evaluate(
		`(async()=>({href:location.href,auth:await window.omp.updater.authInfo(),draft:localStorage.getItem('momo.seed.draft'),korean:localStorage.getItem('momo.seed.korean'),large:(localStorage.getItem('momo.seed.large')??'').length,replyLanguage:await window.omp.prefs.get('replyLanguage'),seedSession:await ${FIND_SEED_SESSION},afterMigration:localStorage.getItem('momo.seed.afterMigration'),userAgent:navigator.userAgent}))()`,
	);
	assert(observed !== null && typeof observed === "object");
	assert(
		"userAgent" in observed && typeof observed.userAgent === "string" && !observed.userAgent.includes("Electron/"),
	);
	const seed = (observed as { seedSession?: { id?: string; title?: string | null } | null }).seedSession;
	console.log(JSON.stringify({ ...observed, seedSessionId: seed?.id, seedSessionTitle: seed?.title }));
}
