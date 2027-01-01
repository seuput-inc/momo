import { Suspense } from "react";
import type { ExtensionUIRequest, ToolCallContent } from "../../../shared/rpc-types";
import { lazyChunk } from "../../lib/chunk-load";
import { Skeleton } from "../common";

// Its own chunk too: the A2UI engine (web_core, zod) and its views load with the first card that needs them. One loader
// for both places it draws, since what this file adds runs on the phone's first screen.
const a2uiChunk = () => import("./renderers/A2uiRenderer");
const LazyA2uiCard = lazyChunk(() => a2uiChunk().then(module => ({ default: module.A2uiCard })));
const LazyA2uiWaiting = lazyChunk(() => a2uiChunk().then(module => ({ default: module.A2uiWaiting })));

export interface A2uiCardProps {
	block?: ToolCallContent;
	toolCallId: string;
	live?: boolean;
}

/**
 * A `momo_ui` call's card: `live`, its own row in the chat under the work card (the one that may answer); otherwise the
 * step's folded body, drawn inert. While the chunk loads, a block in the card's place, never a spinner.
 */
export function A2uiChatCard({ block, toolCallId, live }: Partial<A2uiCardProps>) {
	return toolCallId ? (
		<Suspense fallback={<Skeleton className="h-24 w-full" />}>
			<LazyA2uiCard block={block} live={live} toolCallId={toolCallId} />
		</Suspense>
	) : null;
}

/** The dock's row while a `momo_ui` call waits for the person (ExtensionDialog); its chunk is the card's. */
export interface A2uiWaitingProps {
	callId: string;
	request: Extract<ExtensionUIRequest, { method: "form" }>;
	remaining: number | null;
}

export function A2uiWaitingRow(props: A2uiWaitingProps) {
	return (
		<Suspense fallback={null}>
			<LazyA2uiWaiting {...props} />
		</Suspense>
	);
}
