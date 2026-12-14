import imageRoutes from "../../native/momo/crates/agent/src/agent/image-routes.json";
import { accountProviderKey } from "./account-provider";
import type { AccountModelDescriptor, RegisteredAccount } from "./accounts";

type Kinds = { anyModel: readonly string[]; imageModel: readonly string[] };

/**
 * Whether `momo_generate_image` can make an image with this model on this account: the core's `can_generate`
 * (`image_generation.rs`) over the same `image-routes.json`. Google AI Ultra's Gemini is a chat model there and
 * makes no image; Antigravity's and ChatGPT's do, through the service's own image model.
 */
export function canGenerateImage(
	account: Pick<RegisteredAccount, "backend">,
	model: Pick<AccountModelDescriptor, "id" | "provider" | "subProvider">,
): boolean {
	const kinds = (rules: Kinds, name: string) =>
		rules.anyModel.includes(name) ||
		(rules.imageModel.includes(name) &&
			imageRoutes.imageModelIds.some(part => model.id.toLowerCase().includes(part)));
	const { backend } = account;
	if (backend.kind === "provider_cli") return imageRoutes.providerCli.includes(backend.provider);
	if (backend.kind === "direct_api") return kinds(imageRoutes.directApi, accountProviderKey(backend));
	const provider = model.subProvider ?? model.provider;
	return Boolean(provider) && kinds(imageRoutes.omp, provider);
}
