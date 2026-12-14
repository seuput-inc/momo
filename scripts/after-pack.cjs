const crypto = require("node:crypto");
const fs = require("node:fs/promises");
const path = require("node:path");
const plist = require("plist");
const bundle = require("./mac-bundle-info.cjs");

/**
 * The packaged Tauri shell. electron-builder's Windows pack, using a custom `electronDist`, and `scripts/package-mac.ts` both end here, before
 * signing: every check below throws and so fails the package.
 */

/** Where the files of a packed app sit: `resources` (Windows: beside the exe; macOS: inside the bundle) and the root. */
function layout(context) {
	const productFilename = context.packager.appInfo.productFilename;
	if (context.electronPlatformName === "darwin") {
		const contents = path.join(context.appOutDir, `${productFilename}.app`, "Contents");
		return {
			contents,
			resources: path.join(contents, "Resources"),
			executable: path.join(contents, "MacOS", productFilename),
		};
	}
	return {
		contents: context.appOutDir,
		resources: path.join(context.appOutDir, "resources"),
		executable: path.join(context.appOutDir, `${productFilename}.exe`),
	};
}

/** A file's SHA-256, streamed. */
async function sha256File(file) {
	const hash = crypto.createHash("sha256");
	const handle = await fs.open(file);
	try {
		for await (const chunk of handle.createReadStream()) hash.update(chunk);
	} finally {
		await handle.close();
	}
	return hash.digest("hex");
}

/** The execute bit exists only on a POSIX file system; a Windows host (a test of the darwin check there) cannot express it. */
async function requireExecutable(platform, file) {
	if (platform === "darwin" && process.platform !== "win32" && ((await fs.stat(file)).mode & 0o111) === 0)
		throw new Error(`${file} is not executable`);
}

/** The shell binary the Tauri runtime stages per packaged platform. */
const SHELL_BINARIES = { darwin: "momo-shell", win32: "momo-shell.exe" };

async function tauriRecord(context) {
	const where = layout(context);
	const file = path.join(
		context.electronPlatformName === "darwin" ? where.resources : where.contents,
		"momo-tauri.build.json",
	);
	let record;
	try {
		record = JSON.parse(await fs.readFile(file, "utf8"));
	} catch (error) {
		if (error.code === "ENOENT") throw new Error(`${file} is missing; stage the Tauri runtime before packaging`);
		throw error;
	}
	if (!record || typeof record !== "object" || Array.isArray(record)) {
		throw new Error(`${file} is not a Tauri build record`);
	}
	return record;
}

async function checkTauri(context, record) {
	const platform = context.electronPlatformName;
	const where = layout(context);
	const binary = SHELL_BINARIES[platform];
	const expected = [binary, ...(platform === "darwin" ? [bundle.LAUNCHER] : [])].sort();
	if (
		record.engine !== "tauri" ||
		record.platform !== platform ||
		record.binary !== binary ||
		(platform === "darwin" && record.launcher !== bundle.LAUNCHER) ||
		!record.files ||
		JSON.stringify(Object.keys(record.files).sort()) !== JSON.stringify(expected)
	) {
		throw new Error("The package does not contain the recorded Tauri runtime and rollback launcher");
	}
	for (const name of expected) {
		const file =
			platform === "darwin" && name === binary ? path.join(where.contents, "MacOS", name) : where.executable;
		if (!(await fs.lstat(file)).isFile() || (await sha256File(file)) !== record.files[name]) {
			throw new Error(`${file} is not the recorded Tauri runtime`);
		}
		await requireExecutable(platform, file);
	}
}

/** Read the same plain page tree as the Tauri host and refuse stale desktop runtimes before signing. */
async function checkApp(context) {
	const { resources } = layout(context);
	for (const name of ["package.json", "out/preload/tauri.js", "out/renderer/index.html"]) {
		const file = path.join(resources, "app", name);
		if (!(await fs.lstat(file)).isFile()) throw new Error(`${file} is not a regular file`);
	}
	for (const name of ["node", "app/out/main", "app.asar"]) {
		const file = path.join(resources, name);
		try {
			await fs.lstat(file);
		} catch (error) {
			if (error.code === "ENOENT") continue;
			throw error;
		}
		throw new Error(`Unexpected legacy package content: ${file}`);
	}
}

/**
 * Momo ships no browser (the owner's decision, 14 Dec 2026: the bundled Brave was 621 MiB, 71 % of the app): Preview
 * runs the Chrome, Edge or Chromium installed on the computer. A `preview-browser` folder or a Brave bundle, framework
 * or executable anywhere in the packed app fails the package, as a stale Node runtime does.
 */
const BUNDLED_BROWSER = /^(preview-browser|Brave Browser\.app|Brave Browser Framework\.framework|brave\.exe)$/i;

async function checkNoBundledBrowser(context) {
	const pending = [layout(context).contents];
	while (pending.length > 0) {
		const dir = pending.pop();
		for (const entry of await fs.readdir(dir, { withFileTypes: true })) {
			const file = path.join(dir, entry.name);
			if (BUNDLED_BROWSER.test(entry.name))
				throw new Error(`Unexpected bundled browser: ${file} (Preview runs the browser installed on the computer)`);
			if (entry.isDirectory()) pending.push(file);
		}
	}
}

/** A Rust crate list scripts/gen-crate-notices.ts commits under LICENSES/: THIRD_PARTY_NOTICES.txt carries it. */
const CRATE_LIST = /-dependencies\.txt$/;

/**
 * The notices that must travel with the binary: the app's own and its dependencies' (committed at the repo root), and
 * every license text under LICENSES/ that THIRD_PARTY_NOTICES.txt names. The crate lists stay out: the notices hold each
 * of their crates and license texts already (sections 3 to 8), so a copy beside them only repeats 2 MiB.
 */
async function checkLicenses(context) {
	const resources = layout(context).resources;
	for (const name of ["LICENSE", "NOTICE", "THIRD_PARTY_NOTICES.txt"]) {
		await fs.access(path.join(resources, name)).catch(() => {
			throw new Error(`${path.join(resources, name)} is missing: the notices must travel with the binary`);
		});
	}
	const licenses = path.join(resources, "LICENSES");
	const shipped = new Set(await fs.readdir(licenses).catch(() => []));
	const notices = await fs.readFile(path.join(resources, "THIRD_PARTY_NOTICES.txt"), "utf8");
	const named = new Set([...notices.matchAll(/\bLICENSES\/([\w-]+(?:\.[\w-]+)*)/g)].map(match => match[1]));
	const missing = [...named].filter(name => !shipped.has(name)).sort();
	if (missing.length)
		throw new Error(
			`${licenses} lacks ${missing.join(", ")}: THIRD_PARTY_NOTICES.txt points to the license text there`,
		);
	const lists = [...shipped].filter(name => CRATE_LIST.test(name)).sort();
	if (lists.length)
		throw new Error(
			`${licenses} holds ${lists.join(", ")}: THIRD_PARTY_NOTICES.txt carries these crate lists, so they stay out of the package`,
		);
}

/**
 * The macOS bundle's Info.plist is written by `scripts/package-mac.ts` from `scripts/mac-bundle-info.cjs`; this holds
 * the finished file to the identity and the policy the app depends on: the bundle id the updater and the pinned
 * certificate's requirement name, the `momo://` scheme (without CFBundleURLTypes `open-url` never fires), a transport
 * policy that leaves ATS on, and a privacy prompt that names the app.
 */
async function checkInfoPlist(context) {
	if (context.electronPlatformName !== "darwin") return;
	const file = path.join(layout(context).contents, "Info.plist");
	const info = plist.parse(await fs.readFile(file, "utf8"));
	if (info.CFBundleIdentifier !== bundle.APP_ID)
		throw new Error(`${file} names bundle id ${info.CFBundleIdentifier}, not ${bundle.APP_ID}`);
	const schemes = (info.CFBundleURLTypes ?? []).flatMap(type => type.CFBundleURLSchemes ?? []);
	if (!schemes.includes("momo")) throw new Error(`${file} registers no momo:// scheme`);
	const transport = info.NSAppTransportSecurity;
	if (transport?.NSAllowsArbitraryLoads !== false || transport?.NSAllowsLocalNetworking !== true) {
		throw new Error(`${file} has no explicit transport policy that leaves ATS on and excepts loopback`);
	}
	for (const key of Object.keys(bundle.PRIVACY)) {
		if (typeof info[key] !== "string" || !/\bMomo\b/.test(info[key]))
			throw new Error(`${file}: ${key} does not name Momo`);
	}
}

/** The ai-memory source's version (native/memory/momo.json) and the binary names `bun run build:memory` makes. */
const AI_MEMORY_SOURCE = path.join(__dirname, "..", "native", "memory", "momo.json");
const AI_MEMORY_BINARIES = { darwin: "ai-memory", win32: "ai-memory.exe" };

/**
 * Fail the package unless the platform's ai-memory binary is in the packed app's Resources (`ai-memory-bin/`, from
 * `bun run build:memory`), executable on macOS (checked on a POSIX host only), and byte-identical to the SHA-256 the
 * build recorded next to it (`ai-memory.build.json`; this runs before signing), built from the current source version.
 */
async function checkAiMemory(context) {
	const platform = context.electronPlatformName;
	const binary = AI_MEMORY_BINARIES[platform];
	if (!binary) return;
	const source = JSON.parse(await fs.readFile(AI_MEMORY_SOURCE, "utf8"));
	const resources =
		platform === "darwin"
			? path.join(context.appOutDir, `${context.packager.appInfo.productFilename}.app`, "Contents", "Resources")
			: path.join(context.appOutDir, "resources");
	const directory = path.join(resources, "ai-memory-bin");
	const file = path.join(directory, binary);
	let bytes;
	let record;
	try {
		bytes = await fs.readFile(file);
		record = JSON.parse(await fs.readFile(path.join(directory, "ai-memory.build.json"), "utf8"));
	} catch {
		throw new Error(`${file} or its build record is missing; run \`bun run build:memory\` before packaging`);
	}
	if (record.binary !== binary)
		throw new Error(`${directory}/ai-memory.build.json describes ${record.binary}, not ${binary}`);
	if (record.version !== source.version) {
		throw new Error(
			`ai-memory was built from version ${record.version}, native/memory is ${source.version}; run \`bun run build:memory\``,
		);
	}
	// The execute bit exists only on a POSIX file system; a Windows host cannot express it (every file reads as 0o666),
	// so the mode is tested only where it means something. The recorded hash below is checked everywhere.
	if (platform === "darwin" && process.platform !== "win32" && ((await fs.stat(file)).mode & 0o111) === 0)
		throw new Error(`${file} is not executable`);
	const actual = crypto.createHash("sha256").update(bytes).digest("hex");
	if (actual !== record.binarySha256) {
		throw new Error(`${file} hashes to ${actual}; its build record expects ${record.binarySha256}`);
	}
}

/** The release the app ships (`bun run build:agent-desktop` unpacks it) and each packaged platform's pinned target. */
const AGENT_DESKTOP_PIN = path.join(__dirname, "agent-desktop-pin.json");
const AGENT_DESKTOP_TARGETS = { darwin: "darwin-arm64", win32: "win32-x64" };

/**
 * Fail the package unless the platform's agent-desktop is in the packed app's Resources (`agent-desktop-bin/`, from
 * `bun run build:agent-desktop`): its build record names the pinned version, target and archive hash, every pinned
 * binary is there byte-identical to the record (this runs before signing), executable on macOS (POSIX host only),
 * with upstream's LICENSE beside it.
 */
async function checkAgentDesktop(context) {
	const platform = context.electronPlatformName;
	const key = AGENT_DESKTOP_TARGETS[platform];
	if (!key) return;
	const pin = JSON.parse(await fs.readFile(AGENT_DESKTOP_PIN, "utf8"));
	const target = pin.targets[key];
	const resources =
		platform === "darwin"
			? path.join(context.appOutDir, `${context.packager.appInfo.productFilename}.app`, "Contents", "Resources")
			: path.join(context.appOutDir, "resources");
	const directory = path.join(resources, "agent-desktop-bin");
	let record;
	try {
		record = JSON.parse(await fs.readFile(path.join(directory, "agent-desktop.build.json"), "utf8"));
		await fs.access(path.join(directory, "LICENSE"));
	} catch {
		throw new Error(
			`${directory} has no agent-desktop build record or LICENSE; run \`bun run build:agent-desktop\` before packaging`,
		);
	}
	if (record.version !== pin.version || record.target !== key || record.archiveSha256 !== target.sha256) {
		throw new Error(
			`${directory} holds agent-desktop ${record.version} (${record.target}), not the pinned ${pin.version} (${key}); run \`bun run build:agent-desktop\``,
		);
	}
	for (const name of target.binaries) {
		const file = path.join(directory, name);
		const bytes = await fs.readFile(file).catch(() => {
			throw new Error(`${file} is missing; run \`bun run build:agent-desktop\` before packaging`);
		});
		if (platform === "darwin" && process.platform !== "win32" && ((await fs.stat(file)).mode & 0o111) === 0)
			throw new Error(`${file} is not executable`);
		const actual = crypto.createHash("sha256").update(bytes).digest("hex");
		if (actual !== record.binaries[name])
			throw new Error(`${file} hashes to ${actual}; its build record expects ${record.binaries[name]}`);
	}
}

/** Momo's own Rust binaries (`bun run build:native`, scripts/build-native.ts `BINARIES`), by packaged platform. */
const NATIVE_BINARIES = { darwin: ["momo", "momo-core"], win32: ["momo.exe", "momo-core.exe"] };

/**
 * Fail the package unless every binary built from native/momo is in the packed app's Resources (`momo-bin/`),
 * executable and the bytes its build record names (`momo.build.json`; this runs before signing). Whether the record
 * matches the current sources is `bun run build:native -- --check`'s to say, which the packaging jobs run first.
 */
async function checkNative(context) {
	const platform = context.electronPlatformName;
	const binaries = NATIVE_BINARIES[platform];
	if (!binaries) return;
	const resources =
		platform === "darwin"
			? path.join(context.appOutDir, `${context.packager.appInfo.productFilename}.app`, "Contents", "Resources")
			: path.join(context.appOutDir, "resources");
	const directory = path.join(resources, "momo-bin");
	let record;
	try {
		record = JSON.parse(await fs.readFile(path.join(directory, "momo.build.json"), "utf8"));
	} catch {
		throw new Error(`${directory} has no build record; run \`bun run build:native\` before packaging`);
	}
	for (const name of binaries) {
		const file = path.join(directory, name);
		let stat;
		try {
			stat = await fs.stat(file);
		} catch {
			throw new Error(`${file} is missing; run \`bun run build:native\` before packaging`);
		}
		// A Windows host (a test of the darwin check there) has no execute bit; the recorded hash is checked everywhere.
		if (platform === "darwin" && process.platform !== "win32" && (stat.mode & 0o111) === 0)
			throw new Error(`${file} is not executable`);
		const actual = crypto
			.createHash("sha256")
			.update(await fs.readFile(file))
			.digest("hex");
		if (actual !== record.binaries?.[name]) {
			throw new Error(`${file} hashes to ${actual}; its build record expects ${record.binaries?.[name]}`);
		}
	}
}

/**
 * electron-builder's `afterExtract` hook (Windows): the custom `electronDist` is unpacked as the engine's own exe name,
 * `electron.exe`, which electron-builder renames to `<productName>.exe` after the files are copied in. The shell stage
 * calls its exe `momo-shell.exe`.
 */
async function afterExtract(context) {
	if (context.electronPlatformName !== "win32") return;
	await fs.rename(path.join(context.appOutDir, SHELL_BINARIES.win32), path.join(context.appOutDir, "electron.exe"));
}

/** electron-builder's `afterPack` hook (Windows) and `scripts/package-mac.ts`'s last step before signing. */
async function afterPack(context) {
	await checkTauri(context, await tauriRecord(context));
	await checkApp(context);
	await checkNoBundledBrowser(context);
	await checkLicenses(context);
	await checkInfoPlist(context);
	await checkAiMemory(context);
	await checkAgentDesktop(context);
	await checkNative(context);
}

module.exports = { afterExtract, afterPack, checkLicenses, checkNoBundledBrowser, NATIVE_BINARIES, SHELL_BINARIES };
