/**
 * A model's bytes from the computer its tab runs on, through `fs.readBinary` like the Files viewer's own reads: this
 * computer's file, a paired computer's over the link (under the link's frame limit), or the host's from a phone page.
 * The files a model names beside itself are read the same way, from the model's folder only (model-files.ts).
 *
 * - glTF (`.glb`, `.gltf`) is packed here into one self-contained binary (gltf-pack.ts): its side files are part of
 *   the model, so one that is missing fails the model.
 * - Every other format goes as the file it is, with a reader for what it names (`side`): an OBJ's material library,
 *   an FBX or COLLADA texture. Those only dress the model, so one that is missing, over the limits or not a picture
 *   is skipped and the model is drawn without it.
 */

import type { Model3dFormat } from "../../../../../resources/gui-bridge/modes/a2ui-model3d-contracts";
import { ipcErrorCode } from "../../../../shared/ipc-error-codes";
import { basename } from "../../format";
import { packModel } from "./gltf-pack";
import {
	MODEL3D_MAX_BYTES,
	MODEL3D_MAX_SIBLINGS,
	ModelError,
	ownBuffer,
	type SideKind,
	sideNames,
	sidePath,
} from "./model-files";

/** The file a model names beside itself (`name` as the model writes it), or undefined when there is none to use. */
export type SideReader = (name: string, kind: Exclude<SideKind, "buffer">) => Promise<Uint8Array | undefined>;

/** One model as the engine takes it. */
export interface ModelSource {
	format: Model3dFormat;
	/** A glTF model: one self-contained binary glTF. Any other format: the file as it is. */
	bytes: ArrayBuffer;
	/** The model file's own name, for what is saved from the viewer. */
	name: string;
	side: SideReader;
}

/** The model at `path`, read whole. Throws `ModelError`. */
export async function loadModel(path: string, format: Model3dFormat, tabId: string | undefined): Promise<ModelSource> {
	const read = async (file: string): Promise<Uint8Array> => {
		const result = await (tabId
			? window.omp.fs.readBinary(file, MODEL3D_MAX_BYTES, tabId)
			: window.omp.fs.readBinary(file, MODEL3D_MAX_BYTES)
		).catch(() => undefined);
		if (!result) throw new ModelError("unreadable");
		// Over the viewer's limit the host sends a prefix (`truncated`); over its own it sends nothing.
		if (result.truncated || ipcErrorCode(result) === "file_too_large") throw new ModelError("tooLarge", result.size);
		if (!result.ok) throw new ModelError("unreadable");
		return result.data;
	};
	const name = basename(path);
	const bytes = await read(path);
	if (format === "glb" || format === "gltf") {
		return { format, bytes: await packModel(format, bytes, path, read), name, side: async () => undefined };
	}
	if (bytes.byteLength > MODEL3D_MAX_BYTES) throw new ModelError("tooLarge", bytes.byteLength);

	let total = bytes.byteLength;
	// Each file is read once, whichever of its names asked first; a name that led nowhere is not tried again.
	const reads = new Map<string, Promise<Uint8Array | undefined>>();
	const side: SideReader = async (reference, kind) => {
		for (const candidate of sideNames(reference)) {
			const file = sidePath(path, candidate, kind);
			if (!file) continue;
			let pending = reads.get(file);
			if (!pending) {
				if (reads.size >= MODEL3D_MAX_SIBLINGS) return undefined;
				pending = read(file).then(
					data => {
						total += data.byteLength;
						return total > MODEL3D_MAX_BYTES ? undefined : data;
					},
					() => undefined,
				);
				reads.set(file, pending);
			}
			const data = await pending;
			if (data) return data;
		}
		return undefined;
	};
	return { format, bytes: ownBuffer(bytes), name, side };
}
