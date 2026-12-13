/**
 * A pasted or dropped image uploaded as a GitHub attachment for a Markdown box (Orca `use-github-image-uploads.ts`):
 * the type and size GitHub takes are checked here, the upload is the core's `image_upload` (gh on the tab's machine).
 * A private attachment shown back shares a cached `data:` URL (`attachment`), since the page never loads
 * a remote image itself.
 */
import { useEffect, useState } from "react";
import {
	GITHUB_IMAGE_MAX_BYTES,
	GITHUB_IMAGE_TYPES,
	type GithubImageMap,
	type GithubImageType,
	type GithubTarget,
} from "../../shared/github";
import { toastError } from "../stores/toast";
import { bytesToBase64 } from "./base64";
import { github } from "./github";
import { translate } from "./i18n";
import { LruCache } from "./lru-cache";

/** Uploads `file` and answers its URL, or null after telling why it could not. */
export async function uploadGithubImage(file: File, target: GithubTarget = {}): Promise<string | null> {
	const type = GITHUB_IMAGE_TYPES.find(known => known === file.type) as GithubImageType | undefined;
	if (!type) {
		toastError({ title: translate("githubImage.failed"), error: translate("githubImage.type") });
		return null;
	}
	if (file.size === 0 || file.size > GITHUB_IMAGE_MAX_BYTES) {
		toastError({ title: translate("githubImage.failed"), error: translate("githubImage.size") });
		return null;
	}
	try {
		const { url } = await github({
			op: "image_upload",
			name: file.name || "image",
			contentType: type,
			data: bytesToBase64(new Uint8Array(await file.arrayBuffer())),
			...target,
		});
		return url;
	} catch (error) {
		toastError({ title: translate("githubImage.failed"), error });
		return null;
	}
}

/** Coalesce concurrent reads. Only settled pictures count against the data URL budget. */
const shown = new LruCache<string>(64, 32 * 1024 * 1024);
const pending = new Map<string, Promise<string>>();

function attachment(signed: string): Promise<string> {
	const cached = shown.get(signed);
	if (cached !== undefined) return Promise.resolve(cached);
	const active = pending.get(signed);
	if (active) return active;
	const read = github({ op: "attachment", url: signed })
		.then(({ dataUrl }) => {
			shown.set(signed, dataUrl, dataUrl.length);
			return dataUrl;
		})
		.finally(() => pending.delete(signed));
	pending.set(signed, read);
	return read;
}

/**
 * `body` with each private attachment (`images`: its URL as written → the signed URL) replaced by its picture as a
 * `data:` URL once read; until then, and when a read fails, the body as written (its images show as links).
 */
export function useGithubImages(body: string, images: GithubImageMap | undefined): string {
	const [read, setRead] = useState<{ signature: string; pictures: Record<string, string> }>();
	const signature = images ? JSON.stringify(images) : "";
	useEffect(() => {
		setRead(undefined);
		if (!signature) return;
		let live = true;
		for (const [original, signed] of Object.entries(JSON.parse(signature) as GithubImageMap)) {
			attachment(signed).then(
				dataUrl =>
					live &&
					setRead(current => ({
						signature,
						pictures: {
							...(current?.signature === signature ? current.pictures : undefined),
							[original]: dataUrl,
						},
					})),
				() => undefined,
			);
		}
		return () => {
			live = false;
		};
	}, [signature]);
	if (read?.signature !== signature) return body;
	let text = body;
	for (const [original, dataUrl] of Object.entries(read.pictures)) text = text.split(original).join(dataUrl);
	return text;
}
