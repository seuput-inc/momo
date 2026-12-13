/** One request in an isolated process. Only stock knows how to open a profile's
 * sealed credentials and how to ask the Antigravity CLI for an image over ACP.
 * The core owns routing, quota, file validation and publication. No agent session
 * is started, and neither credentials nor provider errors go back over stdout. */
import { createInterface } from "node:readline";
import { loadOmpModule } from "../omp-package";

interface Input {
	provider: string;
	id: string;
	agentDir?: string;
	grant?: string;
	request: {
		prompt: string;
		inputImages: { data: string; mimeType: string }[];
		imageSize?: string;
		aspectRatio?: string;
		count: number;
	};
}

interface Model {
	id: string;
	api: string;
	provider: string;
	kind?: string;
	hostedImage?: boolean;
}

interface ImageClient {
	generateImage(
		model: Model,
		request: Input["request"],
		options: { apiKey: string; carrier?: Model; signal: AbortSignal },
	): Promise<{ images: { data: string }[] }>;
}

interface Sdk {
	discoverAuthStorage(dir: string): Promise<{
		credentials: { reload(): Promise<void>; list(): Array<{ provider: string }> };
		keys: { get(provider: string): Promise<string | undefined> };
		close(): void;
	}>;
}

interface Grant {
	access: string;
	refresh: string;
	expires: number;
	email?: string;
	accountId?: string;
}

async function credential(input: Input) {
	if (input.provider === "antigravity-cli" && input.grant) {
		const auth = await loadOmpModule<{
			parseAgyStoredCredentials(raw: unknown): Grant;
			refreshAgyCredentials(grant: Grant): Promise<Grant>;
		}>("pi-ai/providers/antigravity-cli/credentials", "parseAgyStoredCredentials", "refreshAgyCredentials");
		const stored = auth.parseAgyStoredCredentials(JSON.parse(input.grant));
		const grant = stored.expires <= Date.now() + 60_000 ? await auth.refreshAgyCredentials(stored) : stored;
		return JSON.stringify({
			token: grant.access,
			refreshToken: grant.refresh,
			expiresAt: grant.expires,
			email: grant.email,
			accountId: grant.accountId,
		});
	}
	if (!input.agentDir) return;
	const sdk = await loadOmpModule<Sdk>("pi-coding-agent/sdk", "discoverAuthStorage");
	const storage = await sdk.discoverAuthStorage(input.agentDir);
	try {
		await storage.credentials.reload();
		if (!storage.credentials.list().some(entry => entry.provider === input.provider)) return;
		return await storage.keys.get(input.provider);
	} finally {
		storage.close();
	}
}

// The plan token must stay in this process. Stock's google-interactions
// adapter builds the signed-in user request, but its chat stream discards
// image output. Request a single, non-streamed image on the same plan endpoint.
// https://ai.google.dev/gemini-api/docs/image-generation
async function planImage(model: Model, request: Input["request"], apiKey: string) {
	const interactions = await loadOmpModule<{
		GOOGLE_INTERACTIONS_BASE_URL: string;
		GOOGLE_INTERACTIONS_PATH: string;
		buildInteractionsRequest(model: Model, context: unknown): Record<string, unknown>;
	}>(
		"pi-ai/providers/google-interactions",
		"GOOGLE_INTERACTIONS_BASE_URL",
		"GOOGLE_INTERACTIONS_PATH",
		"buildInteractionsRequest",
	);
	const { USER_AGENT } = await loadOmpModule<{ USER_AGENT: string }>("pi-utils", "USER_AGENT");
	const content = [
		{ type: "text", text: request.prompt },
		...request.inputImages.map(image => ({ ...image, type: "image" })),
	];
	const body = interactions.buildInteractionsRequest(model, {
		messages: [{ role: "user", content, timestamp: Date.now() }],
	});
	const response = await fetch(interactions.GOOGLE_INTERACTIONS_BASE_URL + interactions.GOOGLE_INTERACTIONS_PATH, {
		method: "POST",
		redirect: "error",
		signal: AbortSignal.timeout(290000),
		headers: { "User-Agent": USER_AGENT, Authorization: `Bearer ${apiKey}`, "Content-Type": "application/json" },
		body: JSON.stringify({
			...body,
			stream: false,
			response_format: { type: "image", aspect_ratio: request.aspectRatio, image_size: request.imageSize },
		}),
	});
	if (!response.ok) return { status: response.status };
	const result = (await response.json()) as {
		steps?: { type: string; content?: { type: string; data?: string }[] }[];
	};
	for (const step of result.steps ?? []) {
		if (step.type !== "model_output") continue;
		const image = step.content?.find(part => part.type === "image" && part.data);
		if (image) return { data: image.data };
	}
	// A completed response without an image may be a refusal. Never retry it elsewhere.
	return { status: 422 };
}

export async function generate(input: Input) {
	const ai = await loadOmpModule<ImageClient>("pi-ai", "generateImage");
	const catalog = await loadOmpModule<{
		getBundledModel(provider: string, id: string): Model | undefined;
		getBundledModels(provider: string): Model[];
	}>("pi-catalog/models", "getBundledModel", "getBundledModels");
	const { provider, id } = input;
	// The account's live Codex catalog can be newer than the installed package.
	// Keep that exact chat id on the subscription transport. Image-only catalog
	// entries need a separate hosted chat carrier from the same provider.
	let model = catalog.getBundledModel(provider, id);
	if (provider === "antigravity-cli") model = { provider, id, api: "antigravity-acp" };
	if (!model && provider === "openai-codex") model = { provider, id, api: "openai-codex-responses" };
	if (!model) return { status: 404 };
	let carrier: Model | undefined;
	if (model.api === "openai-responses" || model.api === "openai-codex-responses") {
		carrier =
			model.kind === "image"
				? catalog.getBundledModels(provider).find(row => row.hostedImage && row.api === model.api)
				: model;
		if (!carrier) return { status: 404 };
	}
	const apiKey = await credential(input).catch(() => undefined);
	if (!apiKey) return { status: 401 };
	if (provider === "google-ai-ultra" && model.api === "google-interactions")
		return planImage(model, input.request, apiKey);
	const result = await ai.generateImage(model, input.request, {
		apiKey,
		carrier,
		signal: AbortSignal.timeout(290000),
	});
	return { data: result.images[0]?.data };
}

if (import.meta.main) {
	// The parent holds stdin open while we work. EOF means the core exited.
	const lines = createInterface({ input: process.stdin });
	lines.on("close", () => process.exit(1));
	const line = await new Promise<string>(resolve => lines.once("line", resolve));
	try {
		const result = await generate(JSON.parse(line));
		await Bun.write(Bun.stdout, JSON.stringify(result));
	} catch (error) {
		const status =
			error && typeof error === "object" && "status" in error && typeof error.status === "number"
				? error.status
				: 500;
		await Bun.write(Bun.stdout, JSON.stringify({ status }));
	}
	process.exit(0);
}
