/**
 * Where Momo's own native binaries are (`native/momo`, staged by `bun run build:native`): the packaged app's
 * `Resources/momo-bin/`, else this checkout's `.cache/momo-bin/<platform>-<arch>/`. The checkout path is the
 * default (from `src/main` under vitest and from `out/main` in a dev run both are two levels below the root), so a
 * test needs no configuration; `index.ts` configures the packaged app.
 */
import { join } from "node:path";

export type NativeBinary = "momo" | "momo-core";

const here = typeof __dirname === "string" ? __dirname : import.meta.dirname;
let location = { packaged: false, resourcesPath: join(here, "..", "..", "resources") };

export function configureNativeBin(options: { packaged: boolean; resourcesPath: string }): void {
	location = { ...options };
}

export function nativeBinPath(name: NativeBinary): string {
	const file = process.platform === "win32" ? `${name}.exe` : name;
	return location.packaged
		? join(location.resourcesPath, "momo-bin", file)
		: join(location.resourcesPath, "..", ".cache", "momo-bin", `${process.platform}-${process.arch}`, file);
}
