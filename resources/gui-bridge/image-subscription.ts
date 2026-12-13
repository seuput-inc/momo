/** Keep stock's settings gate, schema, approval and result hooks. generate_image
 * is an SDK custom tool, so registering a replacement would remove the original
 * and ctx.invokeTool cannot delegate to it. Wrap its post-approval executor once. */
import { constants } from "node:fs";
import { mkdtemp, open, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import type { AgentTool, AgentToolResult } from "@oh-my-pi/pi-agent-core";
import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import { guard } from "./health";
import { imageCallVerdict, SUBSCRIPTION_IMAGE_MODEL } from "./image-subscription-core";

const HOST = "momo_generate_image";
const wrapped = new WeakSet<AgentTool>();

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

async function preview(output: ImageOutput): Promise<AgentToolResult> {
	if (!output.path) throw new Error("Momo returned no image path.");
	const provider = output.provider || output.backend?.provider || output.backend?.kind;
	const size = `${output.width}x${output.height}`;
	// Mounted commands pass only their inner details to ImageRenderer.
	const images: { size: string; data: string; mimeType: string }[] = [];
	const details = { ...output, provider, imagePaths: [output.path], imageCount: 1, images };
	const content: AgentToolResult["content"] = [{ type: "text", text: `Generated image: ${output.path} (${size})` }];
	// Keep the usable path even if the owner moved the file before we read it.
	try {
		const file = await open(output.path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
		try {
			const stat = await file.stat();
			// A mounted result can repeat base64 in content, details and its
			// shell trace. Reserve space for all three in the 64 MiB RPC frame.
			if (stat.isFile() && stat.size === output.bytes && stat.size <= 14 * 1024 * 1024) {
				const data = await file.readFile({ encoding: "base64" });
				const image = { data, mimeType: output.mimeType };
				images.push({ ...image, size });
				content.push({ type: "image", ...image });
			}
		} finally {
			await file.close();
		}
	} catch {
		content.push({ type: "text", text: "The saved image could not be previewed." });
	}
	return { content, details };
}

function routeImage(pi: ExtensionAPI, cwd: string): boolean {
	const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
	if (!session?.hasRpcHostTool?.(HOST)) return false;
	// Both entries are ExtensionToolWrappers. Delegate the already approved
	// write directly to the enabled RPC adapter. The eval bridge and the outer
	// host wrapper would each run a second permission gate for this same call.
	const executor = (name: string) => (session.getToolByName(name) as { tool?: AgentTool } | undefined)?.tool;
	const tool = executor("generate_image");
	if (!tool || typeof tool.execute !== "function") return false;
	if (wrapped.has(tool)) return true;
	const original = tool.execute.bind(tool);
	tool.execute = async (id, params, signal, onUpdate, context) => {
		const host =
			params.model !== SUBSCRIPTION_IMAGE_MODEL &&
			session.hasRpcHostTool(HOST) &&
			session.getEnabledToolNames().includes(HOST) &&
			executor(HOST);
		if (host) {
			const prompt = [
				params.subject,
				params.action,
				params.scene,
				params.composition,
				params.lighting,
				params.style,
				params.text && `Render this text: ${params.text}`,
				...(params.changes ?? []).map(change => `Edit: ${change}`),
			]
				.filter(Boolean)
				.join("\n");
			let folder: string | undefined;
			try {
				const paths: string[] = [];
				for (const image of params.input ?? []) {
					if (image.path) paths.push(image.path);
					else if (image.data) {
						folder ??= await mkdtemp(join(cwd, ".momo-image-"));
						const path = join(folder, String(paths.length));
						const encoded = image.data.trim().replace(/^data:image\/[^;,]+;base64,/i, "");
						if (!encoded || /^data:/i.test(encoded)) throw new Error("Give a base64 image or an image data URL.");
						await writeFile(path, encoded, { encoding: "base64", flag: "wx", mode: 0o600 });
						paths.push(path);
					} else throw new Error("Give a reference image path or image data.");
				}
				const result = await host.execute(
					id,
					{
						prompt,
						size: params.image_size,
						aspect_ratio: params.aspect_ratio,
						reference_images: paths,
						model: params.model || "@stock",
					},
					signal,
					onUpdate,
				);
				const text = result.content.find(block => block.type === "text")?.text;
				if (!text) throw new Error("Momo returned no image.");
				const output = JSON.parse(text) as ImageOutput;
				if (output.useSubscription !== true) return await preview(output);
			} finally {
				if (folder) await rm(folder, { recursive: true, force: true });
			}
		}
		// Only an empty pool or an unmounted host can reach stock. Never retry
		// a failed pool request here, and never run stock's implicit paid chain.
		const verdict = imageCallVerdict(params);
		if ("block" in verdict) throw new Error(verdict.block);
		return original(id, verdict.input, signal, onUpdate, context);
	};
	wrapped.add(tool);
	return true;
}

export function install(pi: ExtensionAPI): void {
	pi.on("tool_call", (event, ctx) => {
		if (event.toolName !== "generate_image") return undefined;
		if (ctx.agent.kind === "main" && routeImage(pi, ctx.cwd)) return undefined;
		// Stock alone would try every keyed provider after a failed subscription.
		const verdict = imageCallVerdict(event.input);
		return "block" in verdict ? { block: true, reason: verdict.block } : { input: verdict.input };
	});
}

export const methods = guard("imageSubscription", {});
