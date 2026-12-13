import { hub, sharedInstance } from "./core/hub";

/** What node's `spawn` (or the core's runner) is handed for a tool: a `.cmd`/`.bat` shim quoted for cmd.exe. */
interface Launch {
	file: string;
	args: string[];
	shell: boolean;
}

const launch = sharedInstance("launch");

/** How `bin` starts with `args` on `platform`: a shell spawn's command and each argument quoted, argv verbatim elsewhere. */
export function launchSpec(bin: string, args: string[], platform: NodeJS.Platform = process.platform): Launch {
	return hub().callOnce<Launch>(launch, "spec", { bin, args, platform });
}
