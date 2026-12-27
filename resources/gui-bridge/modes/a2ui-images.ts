import { type A2uiError, isRecord } from "./a2ui-contracts";
import { isImageSnapshot, localImagePointers } from "./a2ui-images-contracts";

type ImageRequest = { type: "momo_ui_images"; id: string; messages: unknown };
type ImageReply = { imageSnapshots: Record<string, string> } | { errors: A2uiError[] };
type Pending = { expected: string[]; resolve: (reply: ImageReply) => void };
const pending = new Map<string, Pending>();

function failed(message = "Momo could not save the local images."): ImageReply {
	return { errors: [{ code: "VALIDATION_FAILED", path: "/messages", message }] };
}

function complete(value: unknown, expected: string[]): value is Record<string, string> {
	return (
		isRecord(value) &&
		Object.keys(value).length === expected.length &&
		expected.every(pointer => isImageSnapshot(value[pointer]))
	);
}

/** Only the session's host can read the originals. Keep its references out of the model's messages. */
export async function requestImageSnapshots(
	messages: unknown,
	signal: AbortSignal | undefined,
	emit: (event: ImageRequest) => void,
): Promise<ImageReply | undefined> {
	const expected = localImagePointers(messages);
	if (!expected.length) return;
	signal?.throwIfAborted();
	const id = crypto.randomUUID();
	const reply = await new Promise<ImageReply>((resolve, reject) => {
		const finish = (value?: ImageReply) => {
			pending.delete(id);
			clearTimeout(timer);
			signal?.removeEventListener("abort", abort);
			if (value) resolve(value);
			else reject(new Error("Stopped before saving the images."));
		};
		const abort = () => finish();
		const timer = setTimeout(() => finish(failed("Momo timed out saving the local images.")), 30_000);
		pending.set(id, { expected, resolve: finish });
		signal?.addEventListener("abort", abort, { once: true });
		try {
			emit({ type: "momo_ui_images", id, messages });
		} catch {
			finish(failed());
		}
	});
	signal?.throwIfAborted();
	return reply;
}

export function resolveImageSnapshots({ id, imageSnapshots, errors }: Record<string, unknown>): boolean {
	const request = typeof id === "string" && pending.get(id);
	if (!request) return false;
	const { expected, resolve } = request;
	if (Array.isArray(errors) && errors.length > 0) resolve({ errors });
	else if (complete(imageSnapshots, expected)) resolve({ imageSnapshots });
	else resolve(failed());
	return true;
}
