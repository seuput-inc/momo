/**
 * Health check for what Momo downloads to set a machine up: both pinned
 * PortableGits (the core's `tools/setup/plans.rs`), the gh and Node.js archives a Mac without Homebrew
 * installs, the agent-desktop archives of macOS and Windows its updates install
 * (archives.ts, resolved exactly the way the app resolves them), and the
 * agent-desktop release the app ships (scripts/agent-desktop-pin.json, which
 * `bun run build:agent-desktop` downloads for every package). Each file is
 * downloaded in full through the app's own downloader (download.ts), so it
 * passes only when the URL still resolves and its bytes still match the pinned
 * or published SHA-256.
 *
 *   bun scripts/setup-assets-health.ts [--report <file.md>]
 *
 * Exits 1 when anything is broken, after writing the Markdown report to
 * `--report`. `.github/workflows/setup-assets-health.yml` runs it weekly and
 * keeps one GitHub issue open while it fails.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { stopCore } from "../src/main/core/process";
import { type LookupOptions, resolveAgentDesktopRelease, resolveArchiveRelease } from "../src/main/setup/archives";
import { downloadVerified } from "../src/main/setup/download";
import agentDesktopPin from "./agent-desktop-pin.json" with { type: "json" };
import { ensureNative } from "./build-native";

export interface PinnedAsset {
	label: string;
	url: string;
	sha256: string;
}

export type AssetResult = { ok: true; bytes: number } | { ok: false; error: string };

const ATTEMPTS = 3;

/**
 * Git for Windows' PortableGit as machine setup pins it (`PORTABLE_GIT_*` in `crates/core/src/tools/setup/plans.rs`,
 * with the SHA-256 its release notes publish); `setup-assets-health.test.ts` holds the two equal.
 */
export const PORTABLE_GIT = {
	version: "2.56.0.2",
	x64: {
		url: "https://github.com/git-for-windows/git/releases/download/v2.56.0.windows.2/PortableGit-2.56.0.2-64-bit.7z.exe",
		sha256: "075e158ef8e1f0ab80b347e245405d3eca735c2dc88fd8e032e137d0ca61f61b",
	},
	arm64: {
		url: "https://github.com/git-for-windows/git/releases/download/v2.56.0.windows.2/PortableGit-2.56.0.2-arm64.7z.exe",
		sha256: "0f21e681bd33e006e0348dfa1a2be6769efd77e3bfdb247320314facde23a46c",
	},
} as const;

/** Every download machine setup can start, with its expected SHA-256; lookups that failed are listed instead. */
export async function pinnedAssets(lookup: LookupOptions): Promise<{ assets: PinnedAsset[]; failures: string[] }> {
	const assets: PinnedAsset[] = [];
	const failures: string[] = [];
	for (const arch of ["x64", "arm64"] as const) {
		const pin = PORTABLE_GIT[arch];
		assets.push({ label: `PortableGit ${PORTABLE_GIT.version} (${arch})`, url: pin.url, sha256: pin.sha256 });
	}
	for (const [item, name] of [
		["node", "Node.js"],
		["gh", "GitHub CLI"],
	] as const) {
		for (const arch of ["arm64", "x64"]) {
			// Each publisher's own name for the arch, as in its file names.
			const platform = `macOS ${item === "gh" && arch === "x64" ? "amd64" : arch}`;
			try {
				const release = await resolveArchiveRelease(item, arch, lookup);
				assets.push({
					label: `${name} ${release.version} (${platform})`,
					url: release.url,
					sha256: release.sha256,
				});
			} catch (error) {
				failures.push(`${name} lookup (${platform}): ${error instanceof Error ? error.message : String(error)}`);
			}
		}
	}
	for (const [platform, arch] of [
		["darwin", "arm64"],
		["darwin", "x64"],
		["win32", "x64"],
	] as const) {
		const where = `${platform === "darwin" ? "macOS" : "Windows"} ${arch}`;
		try {
			const release = await resolveAgentDesktopRelease(platform, arch, lookup);
			assets.push({
				label: `agent-desktop ${release.version} (${where})`,
				url: release.url,
				sha256: release.sha256,
			});
		} catch (error) {
			failures.push(`agent-desktop lookup (${where}): ${error instanceof Error ? error.message : String(error)}`);
		}
	}
	for (const [key, target] of Object.entries(agentDesktopPin.targets)) {
		assets.push({
			label: `agent-desktop ${agentDesktopPin.version} shipped in the app (${key})`,
			url: `https://github.com/${agentDesktopPin.repo}/releases/download/v${agentDesktopPin.version}/${target.file}`,
			sha256: target.sha256,
		});
	}
	return { assets, failures };
}

/** Download `asset` in full and check its SHA-256; a refused or broken download is retried, a mismatch is final. */
export async function checkAsset(
	asset: PinnedAsset,
	mirror: string | undefined,
	wait: (ms: number) => Promise<void>,
): Promise<AssetResult> {
	const dir = await mkdtemp(join(tmpdir(), "momo-assets-health-"));
	try {
		let error = "";
		for (let attempt = 1; attempt <= ATTEMPTS; attempt++) {
			let bytes = 0;
			try {
				await downloadVerified({
					url: asset.url,
					sha256: asset.sha256,
					file: join(dir, "asset"),
					signal: AbortSignal.timeout(300_000),
					onProgress: progress => {
						bytes = progress.received;
					},
					...(mirror ? { mirror } : {}),
				});
				return { ok: true, bytes };
			} catch (caught) {
				error = caught instanceof Error ? caught.message : String(caught);
				if (/^SHA-256 mismatch/.test(error)) break;
				if (attempt < ATTEMPTS) await wait(attempt * 2000);
			}
		}
		return { ok: false, error };
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
}

export function healthReport(
	results: { asset: PinnedAsset; result: AssetResult }[],
	lookupFailures: string[],
	runUrl: string,
): string {
	const broken = results.flatMap(({ asset, result }) =>
		result.ok ? [] : [`- ${asset.label}: ${result.error} (${asset.url})`],
	);
	return [
		"# Setup downloads health check failed",
		"",
		"Machine setup (src/main/setup/) downloads these on a user's first launch; a broken one means that install fails there.",
		"",
		...broken,
		...lookupFailures.map(failure => `- ${failure}`),
		"",
		`Run: ${runUrl}`,
		"",
	].join("\n");
}

async function main(): Promise<number> {
	// The release lookups and the downloads run in the core.
	ensureNative();
	const reportIndex = process.argv.indexOf("--report");
	const reportPath = reportIndex > 0 ? process.argv[reportIndex + 1] : undefined;
	// Authenticated to api.github.com when the workflow provides a token (60 requests/h without).
	const { assets, failures } = await pinnedAssets({ githubToken: process.env.GITHUB_TOKEN });
	const results: { asset: PinnedAsset; result: AssetResult }[] = [];
	for (const asset of assets) {
		const result = await checkAsset(asset, undefined, ms => Bun.sleep(ms));
		console.log(
			result.ok ? `✓ ${asset.label}: ${result.bytes} bytes, SHA-256 matches` : `✗ ${asset.label}: ${result.error}`,
		);
		results.push({ asset, result });
	}
	for (const failure of failures) console.log(`✗ ${failure}`);
	if (failures.length === 0 && results.every(entry => entry.result.ok)) return 0;
	const run = `${process.env.GITHUB_SERVER_URL ?? "https://github.com"}/${process.env.GITHUB_REPOSITORY ?? "local"}/actions/runs/${process.env.GITHUB_RUN_ID ?? "-"}`;
	const report = healthReport(results, failures, run);
	if (reportPath) await writeFile(reportPath, report);
	console.error(report);
	return 1;
}

if (import.meta.main) {
	const code = await main().finally(stopCore);
	process.exit(code);
}
