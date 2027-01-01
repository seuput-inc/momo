// Opt-in artifact replay only. Run with a trusted, locally built pilot or Momo CLI.
import { execFileSync } from "node:child_process";
import { readdirSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import sharp from "sharp";
import { screenshotBitmap } from "../../e2e/screenshot-bitmap";
import { artifactProblems } from "../../scripts/verify-no-node";
import { packageLayout } from "./package-layout";

const [mode, executable, ...files] = process.argv.slice(2);
if (!executable || !files.length) throw new Error("Expected mode, verifier binary and one or more input files");

function run(input: Buffer | string): unknown {
	return JSON.parse(
		execFileSync(resolve(executable), [], {
			input,
			encoding: "utf8",
			timeout: 10000,
			maxBuffer: 1048576,
		}),
	);
}

async function replay(file: string) {
	if (mode === "package") {
		const root = resolve(file);
		const layout = packageLayout(executable, root);
		const problems = artifactProblems(root, layout);
		return { pass: problems.length === 0, report: { ...layout, problems } };
	}
	if (mode === "node") {
		const pending = [file];
		const forbidden: string[] = [];
		let scanned = 0;
		let paths: string[] = [];
		function flush() {
			if (!paths.length) return;
			const input = JSON.stringify(paths.map(path => basename(path)));
			if (Buffer.byteLength(input) > 1048576) throw new Error("Package name batch too large");
			const flags = run(input);
			if (!Array.isArray(flags) || flags.length !== paths.length || !flags.every(x => typeof x === "boolean"))
				throw new Error("Incomplete package report");
			forbidden.push(...paths.filter((_, i) => flags[i]));
			scanned += paths.length;
			paths = [];
		}
		while (pending.length) {
			const dir = pending.pop();
			if (!dir) throw new Error("Expected a package directory");
			for (const entry of readdirSync(dir, { withFileTypes: true })) {
				const full = join(dir, entry.name);
				if (entry.isDirectory()) pending.push(full);
				else paths.push(full);
				if (paths.length >= 512) flush();
			}
		}
		flush();
		return { pass: scanned > 0 && forbidden.length === 0, report: { scanned, forbidden } };
	}
	if (mode === "usage") {
		const input = Bun.file(file);
		if (input.size > 16384) throw new Error("Expected a single geometry attachment");
		const geometry = await input.json();
		const fields = ["viewportHeight", "height", "top", "bottom", "barTop", "visibleProviders", "minimumFont", "cut"];
		if (
			!geometry ||
			!fields.every(k => Number.isFinite(geometry[k])) ||
			geometry.height <= 0 ||
			geometry.viewportHeight <= 0 ||
			geometry.bottom <= geometry.top
		)
			throw new Error("Invalid usage geometry");
		const results = run(JSON.stringify([geometry]));
		if (!Array.isArray(results) || results.length !== 1) throw new Error("Expected one usage report");
		const report = results[0];
		const checks = ["onScreen", "aboveBar", "oneVisible", "readable", "uncut"];
		if (!report || !checks.every(key => typeof report[key] === "boolean")) throw new Error("Invalid usage report");
		return { pass: checks.every(key => report[key]), report };
	}
	if (mode === "screen" || mode === "preview" || mode === "renderer") {
		const limit = 4096 * 4096;
		const metadata = await sharp(file, { limitInputPixels: limit }).metadata();
		if (metadata.format !== "png") throw new Error("Expected a PNG capture");
		const bitmap = await screenshotBitmap(file);
		if (!bitmap.length || bitmap.length !== metadata.width * metadata.height * 4)
			throw new Error("Invalid bitmap length");
		const report = run(Buffer.concat([Buffer.from("BGRA"), bitmap]));
		if (
			!report ||
			typeof report !== "object" ||
			!("samples" in report) ||
			report.samples !== Math.ceil(bitmap.length / 12)
		)
			throw new Error("Incomplete frame report");
		return { pass: Reflect.get(report, mode) === true, report };
	}
	throw new Error("Unknown preflight mode");
}

for (const file of files) {
	const result = await replay(file);
	console.log(JSON.stringify({ file, mode, ...result }));
	if (!result.pass) process.exitCode = 1;
}
