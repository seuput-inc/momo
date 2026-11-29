/**
 * A stand-in for api.github.com that answers the released Electron app's update check with one release whose Windows
 * asset is the setup the dry run built. The app reaches it through Chromium's own switches
 * (`--host-resolver-rules=MAP api.github.com 127.0.0.1:<port>` + `--ignore-certificate-errors`), so the updater that
 * runs is exactly the released one (src/main/update-release.ts validates the metadata comment, update-provider.ts
 * downloads the asset, electron-updater checks its SHA-512).
 *
 *   bun feed.ts --setup <momo-windows-setup.exe> --version 0.200.0 --cert-dir <dir> [--port 8443]
 *   bun feed.ts --setup <momo-mac-arm64.dmg> --platform mac --version 0.200.0 --cert-dir <dir>   (the Mac's run)
 *
 * `--rollback-dmg <dmg> --rollback-tag v0.127.0 --http-port <n>` also serves the "last Electron release" the shell's launcher
 * downloads when the new shell does not come up (MOMO_LAUNCHER_RELEASE_URL=http://127.0.0.1:<n>): the tag route
 * `/repos/seuput-inc/momo/releases/tags/<tag>` (the release JSON with its momo-update comment) and the asset, over
 * plain HTTP, the same routes and comment format as above.
 * `--seed-port <n>` also serves an isolated HTTPS seed feed: repository access succeeds, no release is offered, and no
 * asset is available. The released app can validate and store a test token without starting an update while it seeds.
 * `--seed-only` (with `--seed-port`, no `--setup`) serves only that seed feed: the real-feed update check
 * (move-mac.sh OMP_MOVE_REAL_FEED) seeds the released app against it and then stops it, so the update itself reaches
 * GitHub with nothing of ours in between.
 *
 * The self-signed certificate for api.github.com is made in `--cert-dir` (never the repository). One JSON line per
 * request on stdout; the first line says it is listening.
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";

const { values } = parseArgs({
	options: {
		setup: { type: "string" },
		version: { type: "string" },
		"cert-dir": { type: "string" },
		platform: { type: "string", default: "windows" },
		port: { type: "string", default: "8443" },
		"seed-port": { type: "string" },
		"seed-only": { type: "boolean", default: false },
		"rollback-dmg": { type: "string" },
		"rollback-tag": { type: "string" },
		"http-port": { type: "string" },
		hostname: { type: "string", default: "127.0.0.1" },
	},
});
const setup = values.setup ?? "";
const version = values.version ?? "0.200.0";
const certDir = values["cert-dir"] ?? "";
const seedOnly = values["seed-only"] === true;
if (!certDir || (!setup && !seedOnly))
	throw new Error(
		"usage: bun feed.ts --setup <file> --version <v> --cert-dir <dir> [--port n] | --seed-only --seed-port <n> --cert-dir <dir>",
	);
const bytes = seedOnly ? new Uint8Array() : new Uint8Array(await Bun.file(setup).arrayBuffer());
const sha512 = createHash("sha512").update(bytes).digest("base64");
const platform = values.platform === "mac" ? "mac" : "windows";
const name = platform === "mac" ? "momo-mac-arm64.dmg" : "momo-windows-setup.exe";
mkdirSync(certDir, { recursive: true });
const key = join(certDir, "feed-key.pem");
const cert = join(certDir, "feed-cert.pem");
if (!existsSync(cert)) {
	const made = Bun.spawnSync([
		"openssl",
		"req",
		"-x509",
		"-newkey",
		"rsa:2048",
		"-nodes",
		"-keyout",
		key,
		"-out",
		cert,
		"-days",
		"2",
		"-subj",
		"/CN=api.github.com",
		// A system-trusted certificate (win-update-gate.ps1 and mac-update-gate.sh import it, since the Tauri app's
		// native network ignores Chromium's switches) needs the name in subjectAltName and serverAuth (Apple's TLS rules).
		"-addext",
		"subjectAltName=DNS:api.github.com",
		"-addext",
		"extendedKeyUsage=serverAuth",
	]);
	if (made.exitCode !== 0) throw new Error(`openssl could not make the feed's certificate: ${made.stderr.toString()}`);
}
const metadata = {
	version,
	releaseDate: new Date().toISOString(),
	files: { [platform]: { name, size: bytes.length, sha512 } },
};
const release = {
	tag_name: `v${version}`,
	name: `v${version}`,
	body: `Dry-run release of the shell move.\n\n<!-- momo-update ${JSON.stringify(metadata)} -->`,
	draft: false,
	prerelease: false,
	assets: [{ id: 1, name, size: bytes.length, url: "https://api.github.com/repos/seuput-inc/momo/releases/assets/1" }],
};
function repoPath(pathname: string): string {
	return pathname.replace(/^\/repos\/seuput-inc\/momo(?=\/|$)/i, "/repos/seuput-inc/momo");
}

const server = seedOnly
	? undefined
	: Bun.serve({
			port: Number(values.port),
			hostname: values.hostname,
			tls: { key: Bun.file(key), cert: Bun.file(cert) },
			fetch(request) {
				const url = new URL(request.url);
				console.log(JSON.stringify({ at: Date.now(), method: request.method, path: url.pathname }));
				const path = repoPath(url.pathname);
				// The token probe (update-auth.ts checkRepoAccess): a public repository answers 200.
				if (path === "/repos/seuput-inc/momo")
					return Response.json({ full_name: url.pathname.slice("/repos/".length), private: false });
				if (path === "/repos/seuput-inc/momo/releases/latest") return Response.json(release);
				if (path === "/repos/seuput-inc/momo/releases") return Response.json([release]);
				// macOS reads the asset as GitHub serves it: a 302 from the API to the storage host (updater.ts signedAssetUrl).
				if (platform === "mac" && path === "/repos/seuput-inc/momo/releases/assets/1")
					return new Response(null, {
						status: 302,
						headers: { location: `https://api.github.com/download/${name}` },
					});
				if (path === "/repos/seuput-inc/momo/releases/assets/1" || path === `/download/${name}`)
					return new Response(bytes, { headers: { "content-type": "application/octet-stream" } });
				return new Response("not here", { status: 404 });
			},
		});
if (values["seed-port"]) {
	const seed = Bun.serve({
		port: Number(values["seed-port"]),
		hostname: "127.0.0.1",
		tls: { key: Bun.file(key), cert: Bun.file(cert) },
		fetch(request) {
			const url = new URL(request.url);
			console.log(JSON.stringify({ at: Date.now(), seed: true, method: request.method, path: url.pathname }));
			const path = repoPath(url.pathname);
			if (path === "/repos/seuput-inc/momo")
				return Response.json({ full_name: url.pathname.slice("/repos/".length), private: false });
			if (path === "/repos/seuput-inc/momo/releases") return Response.json([]);
			return new Response("not here", { status: 404 });
		},
	});
	console.log(JSON.stringify({ seedListening: seed.port }));
}
if (values["rollback-dmg"]) {
	const tag = values["rollback-tag"] ?? "";
	const httpPort = Number(values["http-port"]);
	if (!tag || !httpPort) throw new Error("--rollback-dmg needs --rollback-tag and --http-port");
	const previous = new Uint8Array(await Bun.file(values["rollback-dmg"]).arrayBuffer());
	const previousName = "momo-mac-arm64.dmg";
	const previousMetadata = {
		version: tag.replace(/^v/, ""),
		releaseDate: new Date().toISOString(),
		files: {
			mac: {
				name: previousName,
				size: previous.length,
				sha512: createHash("sha512").update(previous).digest("base64"),
			},
		},
	};
	const previousRelease = {
		tag_name: tag,
		name: tag,
		body: `The last Electron release (a stand-in).\n\n<!-- momo-update ${JSON.stringify(previousMetadata)} -->`,
		draft: false,
		prerelease: false,
		assets: [
			{
				id: 2,
				name: previousName,
				size: previous.length,
				url: `http://127.0.0.1:${httpPort}/repos/seuput-inc/momo/releases/assets/2`,
			},
		],
	};
	const http = Bun.serve({
		port: httpPort,
		hostname: "127.0.0.1",
		fetch(request) {
			const url = new URL(request.url);
			console.log(JSON.stringify({ at: Date.now(), http: true, method: request.method, path: url.pathname }));
			const path = repoPath(url.pathname);
			if (path === `/repos/seuput-inc/momo/releases/tags/${tag}`) return Response.json(previousRelease);
			if (path === "/repos/seuput-inc/momo/releases/assets/2")
				return new Response(previous, { headers: { "content-type": "application/octet-stream" } });
			return new Response("not here", { status: 404 });
		},
	});
	console.log(JSON.stringify({ rollbackListening: http.port, tag, size: previous.length }));
}
console.log(
	JSON.stringify({ listening: server?.port ?? null, version, size: bytes.length, sha512: sha512.slice(0, 12) }),
);
