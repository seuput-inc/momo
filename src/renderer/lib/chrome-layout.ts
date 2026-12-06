import type { ShellMode } from "../hooks/shell-queries";
import type { ChromePlatform } from "./window-chrome";

export type ChromeViewer = "windows" | "mac" | "browser" | "phone";

/** The viewing window owns its chrome, not the computer that owns the session. */
export function chromeViewer(platform: ChromePlatform, mode: ShellMode | null): ChromeViewer {
	if (mode === "phone") return "phone";
	if (mode !== null || platform === "web") return "browser";
	// Only Windows and macOS ship a desktop host.
	return platform === "win32" ? "windows" : platform === "darwin" ? "mac" : "browser";
}

const BROWSER = { bar: "browser", identity: "none", leftInset: 0, captionWidth: 0, trafficLights: 0 } as const;
const PHONE = { ...BROWSER, bar: "phone" } as const;
const WINDOWS = { bar: "desktop", identity: "app-menu", leftInset: 0, captionWidth: 138, trafficLights: 0 } as const;
/**
 * The traffic lights sit at (16, 12) in the 36px row (tauri-shell `main.rs`, Orca's `createMainWindow.ts`: centre 18,
 * radius 6) and take 80px, Orca's `MAC_TRAFFIC_LIGHTS_WIDTH`.
 */
const MAC = { bar: "desktop", identity: "app-name", leftInset: 80, captionWidth: 0, trafficLights: 80 } as const;
const WINDOWS_FULLSCREEN = { ...WINDOWS, captionWidth: 0 } as const;
/** Fullscreen hides the traffic lights: their 80px room closes to Orca's 8px inset (`TitlebarLeftControls.tsx:146`). */
const MAC_FULLSCREEN = { ...MAC, leftInset: 8, trafficLights: 0 } as const;

export type ChromeLayout =
	| typeof WINDOWS
	| typeof WINDOWS_FULLSCREEN
	| typeof MAC
	| typeof MAC_FULLSCREEN
	| typeof BROWSER
	| typeof PHONE;

export function chromeLayout(viewer: ChromeViewer, nativeFullscreen: boolean): ChromeLayout {
	switch (viewer) {
		case "windows":
			return nativeFullscreen ? WINDOWS_FULLSCREEN : WINDOWS;
		case "mac":
			return nativeFullscreen ? MAC_FULLSCREEN : MAC;
		case "browser":
			return BROWSER;
		case "phone":
			return PHONE;
	}
}
