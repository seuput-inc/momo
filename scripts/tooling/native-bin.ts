/** Tooling resolves the binaries staged by build:native. Tests may point
 * at an unpacked application's resources to check the packaged layout. */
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
