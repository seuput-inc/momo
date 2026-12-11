/** Main's handles for desktop session windows. The shell owns their OS state and the pool owns their folders. */
import { join } from "node:path";
import { BrowserWindow, shell } from "electron";
import type { SessionKind } from "../shared/ipc-types";
import { createDesktopWindow } from "./shell-host/electron/index";
import type { WindowPresence } from "./shell-host/shell-calls";
import type { SidecarPool, SpawnInputs, SpawnRequest } from "./sidecar-pool";

/** Open the saved desktop window or a specific local or paired session. The pool resolves its layout and folder. */
export type SpawnWindow = (
	cwd?: string,
	pendingSessionPath?: string,
	kind?: SessionKind,
	device?: string,
	page?: "board",
) => Promise<BrowserWindow | null>;

export class WindowManager {
	// The shim's live list also contains offscreen Preview windows. Mark the ones that own desktop sessions.
	readonly #windows = new WeakSet<BrowserWindow>();
	#windowClosedListeners = new Set<(wcId: number) => void>();
	/** How windows created now first show (an update's relaunch restoring its windows); null: in front, as always. */
	launchPresence: WindowPresence | null = null;
	/**
	 * Subscribe to window teardown (tray aggregates, tab-layout persistence).
	 * A listener set rather than one slot because more than one consumer needs
	 * it — returns the unsubscribe function.
	 */
	subscribeWindowClosed(listener: (wcId: number) => void): () => void {
		this.#windowClosedListeners.add(listener);
		return () => this.#windowClosedListeners.delete(listener);
	}

	async createWindow(
		pool: SidecarPool,
		request: SpawnRequest & SpawnInputs,
		quitting: () => boolean,
	): Promise<BrowserWindow | null> {
		if (quitting()) return null;
		let retry = false;
		const id = await createDesktopWindow(
			{
				show: false,
				...(this.launchPresence ? { presence: this.launchPresence } : {}),
				webPreferences: { contextIsolation: true, nodeIntegration: false, sandbox: true, spellcheck: true },
			},
			async shell => {
				const win = BrowserWindow.fromId(shell.winId);
				if (!win) throw new Error("The reserved window has no handle");
				const wcId = win.webContents.id;
				// The desktop list must lose the window before the pool releases its tabs and saves their layouts.
				win.once("closed", () => {
					if (this.#windows.delete(win)) {
						for (const listener of this.#windowClosedListeners) listener(wcId);
					}
				});
				const receipt = await pool.createDesktopWindow(win, shell, request);
				retry = receipt.retryIfEmpty;
				return receipt.created;
			},
			id => {
				const win = BrowserWindow.fromId(id);
				if (!win || quitting()) return false;
				this.#loadPage(win, request.page);
				return pool.attachDesktopWindow(win, request.device ? undefined : request.sessionPath);
			},
		);
		const win = id === null ? null : BrowserWindow.fromId(id);
		if (!win || win.isDestroyed())
			return retry ? this.createWindow(pool, { ...request, skipLayout: true }, quitting) : null;
		this.#windows.add(win);
		return win;
	}

	#loadPage(win: BrowserWindow, page?: "board"): void {
		// MOMO_STYLEGUIDE=1 opens the internal design style guide instead of the app; `page` a destination page.
		const hash = process.env.MOMO_STYLEGUIDE === "1" ? "/styleguide" : page ? `/${page}` : undefined;
		if (process.env.ELECTRON_RENDERER_URL) {
			const url = new URL(process.env.ELECTRON_RENDERER_URL);
			if (hash) url.hash = hash;
			void win.loadURL(url.toString());
		} else {
			void win.loadFile(join(__dirname, "../renderer/index.html"), { hash });
		}

		// Open external links in browser. Scheme-checked: renderer surfaces
		// (OSC 8 anchors, target=_blank) must not be able to launch arbitrary
		// protocols via middle-click / new-window activation.
		win.webContents.setWindowOpenHandler(({ url }) => {
			if (/^https?:\/\//i.test(url)) void shell.openExternal(url);
			return { action: "deny" };
		});
		// Keep the privileged preload attached only to the desktop shell. Links
		// and dropped documents must not replace it with arbitrary page content.
		win.webContents.on("will-navigate", event => event.preventDefault());
	}

	hasWindow(win: BrowserWindow): boolean {
		return this.#windows.has(win);
	}

	/**
	 * Show+focus a window by its webContents id (the F-OWN focus pattern:
	 * opening an already-attached session foregrounds its owner window
	 * instead of spawning a duplicate). False when unknown or destroyed.
	 */
	focusWindowById(id: number): boolean {
		const win = this.getAllWindows().find(candidate => candidate.webContents.id === id);
		if (!win) return false;
		if (win.isMinimized()) win.restore();
		win.show();
		win.focus();
		return true;
	}

	getMainWindow(): BrowserWindow | null {
		return this.getAllWindows()[0] ?? null;
	}

	/**
	 * Window that should receive user-initiated actions (menu/tray): the
	 * focused window when it's one of ours, else the first live window.
	 */
	getTargetWindow(): BrowserWindow | null {
		const focused = BrowserWindow.getFocusedWindow();
		if (focused && !focused.isDestroyed() && this.hasWindow(focused)) return focused;
		return this.getMainWindow();
	}

	getAllWindows(): BrowserWindow[] {
		return BrowserWindow.getAllWindows().filter(win => !win.isDestroyed() && this.hasWindow(win));
	}
}
