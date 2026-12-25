/**
 * Pre-paint theme script — loaded synchronously from <head>, BEFORE any
 * module. The prefs IPC that resolves the real theme is async, so without
 * this every cold start painted a default first: a flash of the wrong
 * scheme. Mirrors what lib/themes.ts (applyThemeByName → storePaint) leaves in
 * localStorage: "omp.themeScheme" (dark, light or system) and "omp.themePaint"
 * (the page background of the theme shown under each OS scheme, so a saved Nord
 * or Sepia paints its own color, not the Momo default's). With nothing saved
 * here, the color-scheme query answers: main sets nativeTheme.themeSource to the
 * saved theme's scheme before any window opens (src/main/window-chrome.ts), so a
 * window whose renderer never picked a theme still paints the app's, not the OS's.
 * The same color goes into the page's theme-color metas, so an installed phone
 * page's status bar matches before React mounts. Fallback backgrounds are --sc-surface-canvas
 * from theme-dark.css / theme-light.css.
 */
(function () {
	// Shared schemas initialize while ES modules load. Set Zod's global config before the first
	// schema so its optional code-generation probe never trips the page's script-src policy.
	(globalThis.__zod_globalConfig ??= {}).jitless = true;
	try {
		var scheme = localStorage.getItem("omp.themeScheme");
		if (scheme !== "dark" && scheme !== "light") {
			scheme =
				window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches
					? "dark"
					: "light";
		}
		var background = scheme === "dark" ? "#0a0a0a" : "#ffffff";
		try {
			var paint = JSON.parse(localStorage.getItem("omp.themePaint") || "{}");
			if (paint && typeof paint[scheme] === "string" && /^#[0-9a-f]{6}$/i.test(paint[scheme])) {
				background = paint[scheme];
			}
		} catch (e) {
			/* unreadable paint record — the Momo default stands */
		}
		document.documentElement.dataset.theme = scheme;
		document.documentElement.style.backgroundColor = background;
		document.documentElement.style.colorScheme = scheme;
		var metas = document.querySelectorAll('meta[name="theme-color"]');
		for (var i = 0; i < metas.length; i++) metas[i].setAttribute("content", background);
	} catch (e) {
		/* no localStorage — the stylesheet default stands */
	}
	// The boot shell (scripts/boot-shell.ts) lays out like the app: the sidebar at the width it was left at
	// (mirrored by lib/sidebar-width.ts) and, in the desktop app, room for the window controls (lib/window-chrome.ts).
	try {
		var width = parseFloat(localStorage.getItem("omp.sidebarWidth"));
		if (isFinite(width)) document.documentElement.style.setProperty("--boot-sidebar-w", Math.round(width) + "px");
	} catch (e) {
		/* the default width stands */
	}
	// A sidebar left collapsed (mirrored by lib/sidebar-memory.ts): the boot shell paints without it.
	try {
		if (localStorage.getItem("omp.sidebarVisible") === "0") document.documentElement.dataset.bootSidebar = "hidden";
	} catch (e) {
		/* the sidebar shows */
	}
	// The side panel a wide window opens with (mirrored by lib/panel-memory.ts), at its width and on its side. A window
	// that comes back on a bot's own page (lib/page-tab-memory.ts) shows none.
	try {
		var panelWidth = parseFloat(localStorage.getItem("omp.panelWidth"));
		if (isFinite(panelWidth))
			document.documentElement.style.setProperty("--boot-panel-w", Math.round(panelWidth) + "px");
		var slot = new URLSearchParams(window.location.search).get("slot") || "0";
		var pageTabs = JSON.parse(localStorage.getItem("omp.pageTabs:" + slot) || "{}");
		if (pageTabs && typeof pageTabs.active === "string" && pageTabs.active.indexOf("bot:") === 0)
			document.documentElement.dataset.bootPanel = "none";
		else if (localStorage.getItem("omp.panelSide") === "left") document.documentElement.dataset.bootPanel = "left";
	} catch (e) {
		/* the default panel stands */
	}
	try {
		if (navigator.userAgent.indexOf("Electron/") >= 0 || window.__TAURI_INTERNALS__) {
			var platform = navigator.platform.toLowerCase();
			document.documentElement.dataset.platform =
				platform.indexOf("mac") === 0 ? "darwin" : platform.indexOf("win") === 0 ? "win32" : "other";
		}
	} catch (e) {
		/* no platform room is reserved */
	}
})();
