// Opt-in artifact replay only. Run with a trusted, locally built pilot.
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import sharp from "sharp";
import { screenshotBitmap } from "../../e2e/screenshot-bitmap";

const [mode, executable, ...files] = process.argv.slice(2);
if (!executable || !files.length) throw new Error("Expected mode, pilot binary and one or more input files");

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
