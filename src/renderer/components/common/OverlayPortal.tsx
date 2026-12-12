import { type ComponentPropsWithRef, createContext, useContext } from "react";
import { createPortal } from "react-dom";

const OverlayDepth = createContext(0);

/**
 * Keep the outermost dialog/menu on its normal layer. A picker can itself be a dialog
 * opened from a popover (the Run sheet), so type alone cannot order their backdrops.
 * React context follows the opener across body portals, outside its scrolling panel.
 */
export function OverlayPortal({
	container,
	style,
	...props
}: ComponentPropsWithRef<"div"> & { container?: HTMLElement | null }) {
	const depth = useContext(OverlayDepth);
	return createPortal(
		<OverlayDepth value={depth + 1}>
			<div {...props} style={depth ? { ...style, zIndex: `calc(var(--sc-z-popover) + ${depth})` } : style} />
		</OverlayDepth>,
		container ?? document.body,
	);
}
