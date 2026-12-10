import type { PreviewBounds } from "../../shared/preview";
import { hub, sharedInstance } from "../core/hub";

const instance = sharedInstance("previewLayout");

export interface PlacedSurface {
	bounds: PreviewBounds | null;
	visible: boolean;
}

/** A resize applies both native views before its event returns. Streamed pages use the same fit without window clipping. */
export function previewLayout(layout: {
	bounds: PreviewBounds;
	frame: { width: number; height: number } | null;
	window: number[] | null;
	docked: boolean;
	visible: boolean;
	zoom: number;
}) {
	return hub().callOnce<{ page: PlacedSurface; dock: PlacedSurface | null; factor: number }>(
		instance,
		"place",
		layout,
	);
}
