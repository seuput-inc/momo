/**
 * A model's bytes from the computer its tab runs on, through `fs:read-binary` like the Files viewer's own reads: this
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
import type { ModelRangeReader } from "../../../../preload/tauri";
import { ipcErrorCode } from "../../../../shared/ipc-error-codes";
import { basename } from "../../format";
import { chromePlatform } from "../../window-chrome";
import { packModel } from "./gltf-pack";
import {
	MODEL3D_MAX_BYTES,
	MODEL3D_MAX_SIBLINGS,
	MODEL3D_WEB_MAX_BYTES,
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
	meshopt?: boolean;
	/** The model file's own name, for what is saved from the viewer. */
	name: string;
	side: SideReader;
}

// The desktop bridge still encodes each IPC reply. Bound that temporary string
// and its decoded bytes, and keep only one part in flight per file.
const PART_BYTES = 2 * 1024 * 1024;

/** The model at `path`, read whole. Throws `ModelError`. */
export async function loadModel(
	path: string,
	format: Model3dFormat,
	tabId: string | undefined,
	signal?: AbortSignal,
): Promise<ModelSource> {
	const limit = chromePlatform() === "web" ? MODEL3D_WEB_MAX_BYTES : MODEL3D_MAX_BYTES;
	const fs = window.omp.fs as typeof window.omp.fs & ModelRangeReader;
	let reserved = 0;
	/** `beside`: the model a side file belongs to. A link in its folder can lead out of it, which only the host sees. */
	const read = async (file: string, ...beside: [model?: string]): Promise<Uint8Array> => {
		signal?.throwIfAborted();
		const meta = await fs.stat(file, tabId).catch(() => undefined);
		if (!meta?.ok || meta.directory || !Number.isSafeInteger(meta.size) || meta.size < 0)
			throw new ModelError("unreadable");
		const { size } = meta;
		if (size > limit - reserved) throw new ModelError("tooLarge", size + reserved);
		signal?.throwIfAborted();
		// Several texture loaders may ask together. Reserve before the next await.
		reserved += size;
		try {
			const bytes = size > PART_BYTES ? new Uint8Array(size) : undefined;
			for (let offset = 0; offset < size; offset += PART_BYTES) {
				signal?.throwIfAborted();
				const length = Math.min(PART_BYTES, size - offset);
				const result = await fs.readModelRange(file, offset, length, tabId, ...beside).catch(() => undefined);
				if (result && ipcErrorCode(result) === "file_too_large") throw new ModelError("tooLarge", result.size);
				if (
					!result?.ok ||
					result.size !== size ||
					result.data.byteLength !== length ||
					result.truncated !== offset + length < size
				)
					throw new ModelError("unreadable");
				if (!bytes) return result.data;
				bytes.set(result.data, offset);
			}
			return bytes ?? new Uint8Array();
		} catch (error) {
			reserved -= size;
			throw error;
		}
	};
	const readSide = (file: string) => read(file, path);
	const name = basename(path);
	const bytes = await read(path);
	if (format === "glb" || format === "gltf") {
		return { format, ...(await packModel(format, bytes, path, readSide, limit)), name, side: async () => undefined };
	}

	// Each file is read once, whichever of its names asked first; a name that led nowhere is not tried again.
	const reads = new Map<string, Promise<Uint8Array | undefined>>();
	const side: SideReader = async (reference, kind) => {
		for (const candidate of sideNames(reference)) {
			const file = sidePath(path, candidate, kind);
			if (!file) continue;
			let pending = reads.get(file);
			if (!pending) {
				if (reads.size >= MODEL3D_MAX_SIBLINGS) return undefined;
				pending = readSide(file).catch(() => undefined);
				reads.set(file, pending);
			}
			const data = await pending;
			if (data) return data;
		}
		return undefined;
	};
	return { format, bytes: ownBuffer(bytes), name, side };
}
