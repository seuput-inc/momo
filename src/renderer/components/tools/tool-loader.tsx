import { useViewChunk, viewChunk } from "../chat/view-chunk";
import { Skeleton } from "../common";

const registry = viewChunk(() => import("./tool-registry"));

/** The live stage and expanded steps share one registry. Folded steps need their headers alone. */
export function useToolRegistry(wanted: boolean) {
	return useViewChunk(registry, wanted);
}
export const preloadToolRegistry = registry.preload;

export function ToolBodyPlaceholder() {
	return <Skeleton className="h-12 w-full" />;
}

export async function preloadFileChangeRenderers(): Promise<unknown> {
	return (await registry.preload()).preloadFileChangeRenderers();
}

export async function preloadOccasionalRenderers(): Promise<unknown> {
	return (await registry.preload()).preloadOccasionalRenderers();
}
