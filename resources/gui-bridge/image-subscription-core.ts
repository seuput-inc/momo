/**
 * A model-less stock image call walks every available credential, including billed keys.
 * Without an image pool, only the ChatGPT subscription may run.
 */
export const SUBSCRIPTION_IMAGE_MODEL = "openai-codex/gpt-image-2";
export const IMAGE_MODEL_REFUSED = `Without an Image generation pool, media.image uses only the ChatGPT subscription model ${SUBSCRIPTION_IMAGE_MODEL}, so no billed API key is ever used. Call it again without \`model\`. If that fails, report the failure and do not try another image model.`;

type Fields = Record<string, unknown>;

/**
 * Stock's tools/media/prelude-definition.bindArguments is private. Read the gen/edit
 * arguments here because the host must choose the pool or pin the subscription
 * before the stock handler resolves its model. Keep other namespaces on stock.
 */
export function mediaImageInput(op: string, args: unknown, kwargs: unknown = {}): Fields {
	if (op !== "image.gen" && op !== "image.edit") throw new Error("Use momo_generate_image for image transforms.");
	if (!Array.isArray(args)) throw new Error("Expected media image arguments.");
	const positions = op === "image.gen" ? ["prompt"] : ["images", "prompt"];
	const params: Fields = Object.create(null);
	const add = (name: string, value: unknown) => {
		if (Object.hasOwn(params, name)) throw new Error(`media.${op} received ${name} twice.`);
		params[name] = value;
	};
	const options = (fields: unknown) => {
		if (!fields || typeof fields !== "object" || Array.isArray(fields))
			throw new Error("Expected media image options.");
		for (const [key, value] of Object.entries(fields)) add(key, value);
	};
	for (const [i, value] of args.entries()) {
		const key = positions[i];
		if (
			value &&
			typeof value === "object" &&
			!Array.isArray(value) &&
			!(key && ("path" in value || "url" in value || "data" in value))
		)
			options(value);
		else if (!key) throw new Error("Unexpected media image argument.");
		else if (value != null) add(key, value);
	}
	options(kwargs);
	if (params.mask != null) throw new Error("Use momo_generate_image for masked edits.");
	const images = params.images ?? params.image ?? params.input;
	if (op === "image.edit" && (!images || (Array.isArray(images) && images.length === 0)))
		throw new Error("Give a reference image for the edit.");
	return params;
}
