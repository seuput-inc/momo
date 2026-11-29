const { execFile } = require("node:child_process");
const crypto = require("node:crypto");
const fs = require("node:fs/promises");
const os = require("node:os");
const path = require("node:path");
const { promisify } = require("node:util");
const { certificateSha1 } = require("./mac-signing.json");

const run = promisify(execFile);
const SECURITY = "/usr/bin/security";
/** Local copy of the signing identity on the maintainer's Mac (mode 0700). */
const LOCAL_DIR = path.join(os.homedir(), ".momo-signing");

/**
 * The signing identity: `MOMO_MAC_SIGNING_P12_BASE64` and
 * `MOMO_MAC_SIGNING_PASSWORD` (release.yml, from repository secrets), else
 * the maintainer's local copy in ~/.momo-signing.
 */
async function credentials() {
	const encoded = process.env.MOMO_MAC_SIGNING_P12_BASE64;
	const password = process.env.MOMO_MAC_SIGNING_PASSWORD;
	if (encoded && password) return { p12: Buffer.from(encoded, "base64"), password };
	try {
		return {
			p12: await fs.readFile(path.join(LOCAL_DIR, "momo-signing.p12")),
			password: (await fs.readFile(path.join(LOCAL_DIR, "password"), "utf8")).trim(),
		};
	} catch {
		return null;
	}
}

/**
 * Runs `run({ identity, keychain })` with the identity Momo's bundle is signed with (`scripts/package-mac.ts` passes
 * them to `codesign --sign` and `--keychain`). The identity is Momo's own self-signed certificate
 * (`mac-signing.json`), so every build has the same designated requirement (`identifier "com.seuput.momo" and
 * certificate root = H"…"`). macOS keys privacy grants (folders, local network, microphone) to that requirement; an
 * ad-hoc signature's requirement is the build's cdhash, so each update looked like a new app and asked again.
 *
 * The identity goes into a throwaway keychain that codesign reads through `--keychain`; the user's keychain search
 * list is never touched. Without a certificate the build falls back to ad-hoc (`identity: "-"`, no keychain), unless
 * `MOMO_MAC_SIGNING_REQUIRED=1` (release builds) makes that an error.
 */
async function withSigningIdentity(body) {
	const identity = await credentials();
	if (!identity) {
		if (process.env.MOMO_MAC_SIGNING_REQUIRED === "1") {
			throw new Error("Momo signing certificate missing (MOMO_MAC_SIGNING_P12_BASE64 / _PASSWORD)");
		}
		console.warn("[mac-sign] no Momo signing certificate; signing ad-hoc");
		return body({ identity: "-", keychain: null });
	}

	const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-sign-"));
	const keychain = path.join(dir, "signing.keychain-db");
	const p12 = path.join(dir, "identity.p12");
	const keychainPassword = crypto.randomBytes(24).toString("hex");
	/** The user's keychain search list, put back in `finally` (only a hosted runner ever changes it). */
	let searchList = null;
	try {
		await fs.writeFile(p12, identity.p12, { mode: 0o600 });
		await run(SECURITY, ["create-keychain", "-p", keychainPassword, keychain]);
		// No auto-lock while a long build signs.
		await run(SECURITY, ["set-keychain-settings", keychain]);
		await run(SECURITY, ["unlock-keychain", "-p", keychainPassword, keychain]);
		await run(SECURITY, ["import", p12, "-k", keychain, "-P", identity.password, "-T", "/usr/bin/codesign"]);
		await run(SECURITY, [
			"set-key-partition-list",
			"-S",
			"apple-tool:,apple:,codesign:",
			"-s",
			"-k",
			keychainPassword,
			keychain,
		]);
		// Self-signed, so not "valid" (-v): list every code-signing identity.
		const { stdout } = await run(SECURITY, ["find-identity", "-p", "codesigning", keychain]);
		const sha1 = certificateSha1.toUpperCase();
		if (!stdout.toUpperCase().includes(sha1)) {
			throw new Error(`signing certificate is not the pinned Momo certificate ${certificateSha1}`);
		}
		// macOS 26 (GitHub's macos-latest) answers "no identity found" for an identity that only
		// `--keychain` names, so the throwaway keychain joins the search list for the run. Only on a
		// hosted runner: it is ephemeral, and the maintainer's own search list is never touched.
		if (process.env.GITHUB_ACTIONS === "true") {
			const { stdout: listed } = await run(SECURITY, ["list-keychains", "-d", "user"]);
			searchList = listed
				.split("\n")
				.map(line => line.trim().replace(/^"|"$/g, ""))
				.filter(Boolean);
			await run(SECURITY, ["list-keychains", "-d", "user", "-s", keychain, ...searchList]);
		}
		return await body({ identity: sha1, keychain });
	} finally {
		if (searchList) await run(SECURITY, ["list-keychains", "-d", "user", "-s", ...searchList]).catch(() => undefined);
		await run(SECURITY, ["delete-keychain", keychain]).catch(() => undefined);
		await fs.rm(dir, { recursive: true, force: true });
	}
}

module.exports = { withSigningIdentity };
