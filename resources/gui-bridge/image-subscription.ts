/** The media eval prelude is authorized separately for each invocation.
 * Attach to its live handler so the host only receives an approved write. */
import { constants } from "node:fs";
import { mkdtemp, open, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import type { AgentTool, AgentToolResult } from "@oh-my-pi/pi-agent-core";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import type { EvalPreludeContext, EvalPreludeDefinition } from "@oh-my-pi/pi-coding-agent/eval/preludes";
import { guard } from "./health";
import { IMAGE_MODEL_REFUSED, mediaImageInput, SUBSCRIPTION_IMAGE_MODEL } from "./image-subscription-core";
import { asRecord } from "./params";

const HOST = "momo_generate_image";
const wrapped = new WeakSet<EvalPreludeDefinition>();

interface ImageOutput {
	useSubscription?: boolean;
	path: string;
	bytes: number;
	width: number;
	height: number;
	provider?: string;
	backend?: { kind: string; provider?: string };
	mimeType: string;
	model: string;
}

async function preview(output: ImageOutput, silent: boolean): Promise<AgentToolResult> {
	if (!output.path) throw new Error("Momo returned no image path.");
	const provider = output.provider || output.backend?.provider || output.backend?.kind;
	const size = `${output.width}x${output.height}`;
	const files = [
		{
			path: output.path,
			size: output.bytes,
			contentType: output.mimeType,
			width: output.width,
			height: output.height,
		},
	];
	const details = { model: output.model, provider, files };
	const content: AgentToolResult["content"] = silent
		? []
		: [{ type: "text", text: `Generated image: ${output.path} (${size})` }];
	// Keep the usable path even if the owner moved the file before we read it.
	try {
		const file = await open(output.path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
		try {
			const stat = await file.stat();
			// Reserve space in the 64 MiB RPC frame for the eval output and trace.
			if (stat.isFile() && stat.size === output.bytes && stat.size <= 14 * 1024 * 1024) {
				const data = await file.readFile({ encoding: "base64" });
				content.push({ type: "image", data, mimeType: output.mimeType });
			}
		} finally {
			await file.close();
		}
	} catch {
		content.push({ type: "text", text: "The saved image could not be previewed." });
	}
	return { content, details };
}

function list(value: unknown): unknown[] {
	return value == null ? [] : Array.isArray(value) ? value : [value];
}

async function pooledImage(host: AgentTool, params: Record<string, unknown>, cwd: string, ctx: EvalPreludeContext) {
	const prompt = [
		params.prompt ?? params.subject,
		params.action,
		params.scene,
		params.composition,
		params.lighting,
		params.style,
		params.text && `Render this text: ${params.text}`,
		...list(params.changes).map(change => `Edit: ${change}`),
	]
		.filter(Boolean)
		.join("\n");
	if (!prompt.trim()) throw new Error("Give an image prompt.");
	const paths: string[] = [];
	let folder: string | undefined;
	try {
		for (const image of [...list(params.images ?? params.image ?? params.input), ...list(params.references)]) {
			const ref =
				typeof image === "string" ? (/^data:/i.test(image) ? { data: image } : { path: image }) : asRecord(image);
			if (typeof ref.path === "string" && ref.path) paths.push(ref.path);
			else if (typeof ref.data === "string") {
				folder ??= await mkdtemp(join(cwd, ".momo-image-"));
				const path = join(folder, String(paths.length));
				const encoded = ref.data.trim().replace(/^data:image\/[^;,]+;base64,/i, "");
				if (!encoded || /^data:/i.test(encoded)) throw new Error("Give a base64 image or an image data URL.");
				await writeFile(path, encoded, { encoding: "base64", flag: "wx", mode: 0o600 });
				paths.push(path);
			} else throw new Error("Give a reference image path or image data.");
		}
		const result = await host.execute(
			ctx.toolCallId,
			{
				prompt,
				output_path: params.outputPath ?? params.output_path,
				size: params.size ?? params.image_size ?? params.imageSize,
				aspect_ratio: params.aspectRatio ?? params.aspect_ratio,
				reference_images: paths,
				model: params.model || "@stock",
			},
			ctx.signal,
			ctx.onUpdate,
		);
		const text = result.content.find(block => block.type === "text")?.text;
		if (!text) throw new Error("Momo returned no image.");
		const output = JSON.parse(text) as ImageOutput;
		if (output.useSubscription !== true) return await preview(output, params.silent === true);
	} finally {
		if (folder) await rm(folder, { recursive: true, force: true });
	}
}

export function install(pi: ExtensionAPI): void {
	pi.on("tool_call", (event, ctx) => {
		if (event.toolName !== "eval") return;
		const session = pi.pi.AgentRegistry.global().get(ctx.agent.id)?.session;
		if (!session?.getEvalPreludes) return { block: true, reason: "Cannot check the session's media policy." };
		const media = session.getEvalPreludes().find(p => p.name === "media");
		if (!media?.invoke || wrapped.has(media)) return;
		const original = media.invoke.bind(media);
		media.invoke = async (input, context) => {
			const { op, args, kwargs } = asRecord(input);
			// Generic hosted jobs can also submit image requests without the pool.
			if (op === "job.run" || op === "job.submit")
				throw new Error("Momo cannot verify image billing for hosted media jobs.");
			if (typeof op !== "string" || !op.startsWith("image.")) return original(input, context);
			const params = mediaImageInput(op, args, kwargs);
			// invokeEvalPrelude has already approved this particular media write. Use only
			// the enabled RPC adapter underneath its wrapper to avoid a second prompt.
			if (
				ctx.agent.kind === "main" &&
				params.model !== SUBSCRIPTION_IMAGE_MODEL &&
				session.hasRpcHostTool?.(HOST) &&
				session.getEnabledToolNames().includes(HOST)
			) {
				const host = (session.getToolByName(HOST) as { tool?: AgentTool } | undefined)?.tool;
				if (host) {
					const result = await pooledImage(host, params, ctx.cwd, context);
					if (result) return result;
				}
			}
			if (params.model !== undefined && params.model !== "" && params.model !== SUBSCRIPTION_IMAGE_MODEL)
				throw new Error(IMAGE_MODEL_REFUSED);
			// A failed pool request throws above. Never retry it on stock.
			return original({ op, args: [], kwargs: { ...params, model: SUBSCRIPTION_IMAGE_MODEL } }, context);
		};
		wrapped.add(media);
	});
}

export const methods = guard("imageSubscription", {});
