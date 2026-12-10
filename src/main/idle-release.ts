import type { IpcAgentBackendId } from "../shared/ipc-types";
import { type MemoryReading, sample } from "./memory-sampler";

interface ReleaseTab {
	tabId: string;
	pid?: number;
	quiet?: boolean;
	backend?: IpcAgentBackendId;
	supportsHibernation?: boolean;
}

/** The stall record always gets the real reading. A test launch can substitute the one used for pressure. */
export function readWatchMemory(testReading?: MemoryReading | null) {
	return sample<{ real: MemoryReading | null; memoryShort: boolean }>("memory.watchReading", { testReading });
}

/** Give back now uses the core's backend-specific process check without advancing its automatic eviction clock. */
export async function canGiveBack(tab: ReleaseTab | undefined): Promise<boolean> {
	return tab !== undefined && (await sample<boolean>("memory.canGiveBack", { tab })) === true;
}
