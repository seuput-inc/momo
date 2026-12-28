import type { ITheme, Terminal } from "@xterm/xterm";
import {
	Bookmark,
	ChevronDown,
	ClipboardPaste,
	Columns2,
	Copy,
	Eraser,
	Keyboard,
	Pencil,
	Plus,
	RotateCcw,
	RotateCw,
	Rows2,
	Search,
	Square,
	SquareTerminal,
	Terminal as TerminalIcon,
	TextSelect,
	Trash2,
	X,
} from "lucide-react";
import {
	type DragEvent,
	type MouseEvent as ReactMouseEvent,
	useCallback,
	useEffect,
	useId,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { shellKindOf, shellQuote } from "../../../shared/shell-quote";
import type { SshTarget } from "../../../shared/ssh-tools";
import { commandInput, commandsFor } from "../../../shared/terminal-commands";
import {
	TERMINAL_OUTPUT_BUDGET,
	TERMINAL_SHELL_PREF,
	type TerminalLeaseState,
	type TerminalOperation,
	type TerminalShell,
	type TerminalSnapshot,
} from "../../../shared/terminal-types";
import { currentShellMode, useCompactShell, useShellInput, useShellMode } from "../../hooks/use-shell-mode";
import { DICTATION_TEXT_EVENT } from "../../lib/dictation-target";
import { FILE_DRAG_TYPE, readFileDrag } from "../../lib/file-drag";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import {
	actionKbd,
	chordFromEvent,
	compileKeymap,
	KEYMAP_ACTIONS,
	type KeymapOverrides,
	PLATFORM,
} from "../../lib/keymap";
import { openLocalPath, verifyPath } from "../../lib/markdown-path-link";
import { openExternal } from "../../lib/open-external";
import {
	setTerminalFontScale,
	subscribeTerminalAppearance,
	terminalFontScale,
	terminalPalette,
	withPalette,
} from "../../lib/terminal-appearance";
import { markTabOnBell } from "../../lib/terminal-bell";
import { trackTerminalGpu } from "../../lib/terminal-gpu";
import { writeTerminalInput } from "../../lib/terminal-input";
import {
	applyModifiers,
	FONT_SCALE_DEFAULT,
	FONT_SCALE_STEP,
	fontSizeFor,
	type HeldModifiers,
	isSingleKey,
	optionWordMotion,
	zoomKey,
} from "../../lib/terminal-keys";
import { isLinkClick, pathLinkProvider } from "../../lib/terminal-links";
import { TerminalLocalEcho } from "../../lib/terminal-local-echo";
import { osc52Handler } from "../../lib/terminal-osc52";
import {
	closeTerminal,
	focusedTerminal,
	NO_PANES,
	type PaneRect,
	paneIds,
	paneRects,
	pickTerminal,
	type SplitDirection,
	splitTerminal,
	type TerminalPanes,
	unsplit,
} from "../../lib/terminal-panes";
import { pollTerminal } from "../../lib/terminal-poll";
import { chromePlatform } from "../../lib/window-chrome";
import { useHostView } from "../../stores/remote";
import { useSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { ensureTerminalCommands, useTerminalCommandsStore } from "../../stores/terminal-commands";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import {
	anchorFromEvent,
	Banner,
	Button,
	ConfirmDialog,
	ContextMenu,
	type ContextMenuAnchor,
	type ContextMenuItem,
	EmptyState,
	IconButton,
	Input,
	MenuButton,
	Modal,
	Spinner,
	Tabs,
} from "../common";
import { AddToChatButton } from "./notes/AddToChat";
import { causeMessage, omitKey, useLatest } from "./panel-hooks";
import { PanelErrorBanner, PanelExpandButton } from "./panel-primitives";
import { TerminalCommandsDialog } from "./TerminalCommandsDialog";
import { TerminalFind, type TerminalSearch } from "./TerminalFind";
import { TerminalKeyBar } from "./TerminalKeyBar";
import "@xterm/xterm/css/xterm.css";

const MAC = PLATFORM === "mac";
const WINDOWS = PLATFORM === "windows";
const BUSY_PROBE_MS = 4000;
const ANSI_BASES = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"] as const;

/** xterm's palette for the page's theme under any user-imported palette (`terminal-appearance.ts`). */
export function terminalTheme(element: HTMLElement): ITheme {
	const style = getComputedStyle(element);
	const read = (name: string) => style.getPropertyValue(name).trim();
	const color = (name: string) => read(`--sc-${name}`);
	const theme: ITheme = {
		background: color("surface-1"),
		foreground: color("text"),
		cursor: color("text"),
		cursorAccent: color("surface-1"),
		selectionBackground: read("--sc-selection"),
	};
	for (const name of ANSI_BASES) {
		theme[name] = read(`--sc-ansi-${name}`);
		(theme as Record<string, string>)[`bright${name[0].toUpperCase()}${name.slice(1)}`] = read(
			`--sc-ansi-bright-${name}`,
		);
	}
	return withPalette(theme, terminalPalette());
}

export interface TerminalMount {
	terminal: Pick<
		Terminal,
		| "cols"
		| "rows"
		| "options"
		| "write"
		| "onData"
		| "focus"
		| "clear"
		| "getSelection"
		| "dispose"
		| "attachCustomKeyEventHandler"
	> &
		Partial<
			Pick<
				Terminal,
				| "buffer"
				| "resize"
				| "reset"
				| "onBell"
				| "onTitleChange"
				| "selectAll"
				| "clearSelection"
				| "parser"
				| "registerLinkProvider"
				| "paste"
			>
		>;
	fit(): void;
	search?: TerminalSearch;
	onUrl?: (event: MouseEvent, uri: string) => void;
}

export async function mountTerminal(element: HTMLElement): Promise<TerminalMount> {
	const [{ Terminal }, { FitAddon }, { SearchAddon }, { WebLinksAddon }] = await Promise.all([
		import("@xterm/xterm"),
		import("@xterm/addon-fit"),
		import("@xterm/addon-search"),
		import("@xterm/addon-web-links"),
	]);
	const terminal = new Terminal({
		cursorBlink: true,
		fontSize: 12,
		fontFamily: getComputedStyle(element).getPropertyValue("--sc-font-mono").trim() || "monospace",
		scrollback: 10000,
		theme: terminalTheme(element),
		allowProposedApi: true,
		macOptionIsMeta: false,
	});
	const fit = new FitAddon();
	const search = new SearchAddon();
	terminal.loadAddon(fit);
	terminal.loadAddon(search);
	const mount: TerminalMount = { terminal, fit: () => fit.fit(), search };
	terminal.loadAddon(new WebLinksAddon((event, uri) => mount.onUrl?.(event, uri)));
	terminal.open(element);
	trackTerminalGpu(terminal);
	return mount;
}

function clearScreen(view: TerminalMount): void {
	view.terminal.clear();
	view.terminal.write("\u001b[2J\u001b[3J\u001b[H");
}

function copySelection(
	view: TerminalMount | null | undefined,
	onError: (error: string) => void,
	requireText = false,
): Promise<void> {
	const text = view?.terminal.getSelection() ?? "";
	if (requireText && !text) return Promise.resolve();
	return navigator.clipboard.writeText(text).catch(error => onError(String(error)));
}

async function pasteToTerminal(
	write: (text: string) => Promise<unknown> | void,
	onError: (error: string) => void,
	skipEmpty = false,
): Promise<void> {
	try {
		const text = await navigator.clipboard.readText();
		if (!skipEmpty || text) await write(text);
	} catch (error) {
		onError(String(error));
	}
}

function clearViewport(
	handle: { current: TerminalMount | null } | undefined,
	mode: "clear" | "reset",
	runClear: () => Promise<unknown>,
	onError?: (error: string) => void,
): void {
	const view = handle?.current;
	void runClear()
		.then(result => {
			if (result === null || !view || handle?.current !== view) return;
			if (mode === "reset") view.terminal.reset?.();
			else clearScreen(view);
		})
		.catch(error => onError?.(String(error)));
}

function writeAsync(view: TerminalMount, data: string, onDone?: () => void): Promise<void> {
	return new Promise(resolve =>
		view.terminal.write(data, () => {
			onDone?.();
			resolve();
		}),
	);
}

const withLeadingSep = (items: ContextMenuItem[], enabled = true): ContextMenuItem[] =>
	enabled ? items.map((item, i) => (i === 0 ? { ...item, separatorBefore: true } : item)) : items;

let compiledKeymap: { overrides: KeymapOverrides; map: Map<string, string> } | null = null;
function terminalAction(event: KeyboardEvent): "find" | "terminal.new" | "terminal.quick" | null {
	const chord = chordFromEvent(event);
	if (!chord) return null;
	const overrides = useUiStore.getState().keymapOverrides;
	if (compiledKeymap?.overrides !== overrides)
		compiledKeymap = { overrides, map: compileKeymap(KEYMAP_ACTIONS, overrides) };
	const action = compiledKeymap.map.get(chord);
	return action === "find" || action === "terminal.new" || action === "terminal.quick" ? action : null;
}

let osc52Warned = false;

export interface TerminalMenuExtra {
	panes: ContextMenuItem[];
	close?: ContextMenuItem;
}

interface TerminalViewportProps {
	tabId: string;
	id: string;
	onStatus: (snapshot: TerminalSnapshot) => void;
	onError: (error: string) => void;
	mount?: (element: HTMLElement) => TerminalMount | Promise<TerminalMount>;
	handle: { current: TerminalMount | null };
	predict?: boolean;
	transform?: (data: string) => string;
	fontSize?: number;
	takeFocus?: boolean;
	onLease?: (lease: TerminalLeaseState | undefined) => void;
	claimTick?: number;
	shell?: string;
	onTitle?: (title: string) => void;
	onZoom?: (change: "smaller" | "larger" | "reset") => void;
	onFocusPane?: () => void;
	menu?: TerminalMenuExtra;
	exited?: boolean;
}

export function TerminalViewport(props: TerminalViewportProps) {
	const {
		tabId,
		id,
		onStatus,
		onError,
		mount = mountTerminal,
		handle,
		predict = false,
		claimTick = 0,
		exited = false,
	} = props;
	const element = useRef<HTMLDivElement>(null);
	const t = useT();
	const refit = useRef<(() => void) | null>(null);
	const fontChanged = useRef<(() => void) | null>(null);
	const [sized, setSized] = useState(true);
	const [screen, setScreen] = useState(0);
	const [search, setSearch] = useState<TerminalSearch | null>(null);
	const [finding, setFinding] = useState(false);
	const [menuAt, setMenuAt] = useState<(ContextMenuAnchor & { selection: boolean }) | null>(null);
	const latest = useLatest({ ...props, takeFocus: props.takeFocus ?? true, t });

	const write = useCallback(
		(data: string) => writeTerminalInput(tabId, id, data).catch(error => onError(String(error))),
		[tabId, id, onError],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: screen explicitly replaces a stuck xterm.
	useEffect(() => {
		if (!element.current) return;
		const target = element.current;
		let stopped = false;
		let cleanup = () => {};
		void (async () => {
			const view = await mount(target);
			if (stopped) {
				view.terminal.dispose();
				return;
			}
			handle.current = view;
			setSearch(view.search ?? null);
			const fail = (error: unknown) => {
				if (!stopped) onError(causeMessage(error));
			};
			const request = (operation: TerminalOperation) =>
				window.omp.terminal.request(tabId, operation).catch(error => {
					fail(error);
					return null;
				});
			const echo = predict
				? new TerminalLocalEcho({
						write: data => view.terminal.write(data),
						anchor: () => {
							const buffer = view.terminal.buffer?.active;
							if (buffer?.type !== "normal") return null;
							const line = buffer.getLine(buffer.baseY + buffer.cursorY)?.translateToString(true) ?? "";
							return line.length <= buffer.cursorX ? buffer.cursorX : null;
						},
						cols: () => view.terminal.cols,
					})
				: null;
			const type = (data: string) => void writeTerminalInput(tabId, id, data).catch(fail);

			let replaying = true;
			view.onUrl = (event, uri) => {
				if (!isLinkClick(event, MAC)) return;
				const ui = useUiStore.getState();
				if (ui.linkPreview !== event.shiftKey && /^https?:\/\//i.test(uri)) ui.openPreview(uri);
				else openExternal(uri);
			};
			const onDictated = (event: Event) => {
				if (!view.terminal.paste) return;
				event.preventDefault();
				view.terminal.paste((event as CustomEvent<string>).detail);
			};
			target.addEventListener(DICTATION_TEXT_EVENT, onDictated);

			view.terminal.attachCustomKeyEventHandler(event => {
				if (event.type !== "keydown") return true;
				const take = (fn: () => void) => {
					event.preventDefault();
					fn();
					return false;
				};
				const action = terminalAction(event);
				if (action === "find") return take(() => setFinding(true));
				if (action === "terminal.new" || action === "terminal.quick") return false;
				const zoom = zoomKey(event, MAC);
				if (zoom && latest.current.onZoom) return take(() => latest.current.onZoom?.(zoom));
				const motion = MAC ? optionWordMotion(event) : null;
				if (motion) return take(() => type(motion));
				const isMod = (key: string) =>
					(event.metaKey && event.key === key) ||
					(event.ctrlKey && event.shiftKey && event.key.toLowerCase() === key);
				if (isMod("c")) {
					void copySelection(view, onError);
					return false;
				}
				if (isMod("v")) {
					void pasteToTerminal(type, onError);
					return false;
				}
				return true;
			});

			let lease: TerminalLeaseState | undefined;
			const resize = () => {
				if (lease === "other" || !element.current?.clientWidth || !element.current?.clientHeight) return;
				view.fit();
				void request({ action: "resize", id, cols: view.terminal.cols, rows: view.terminal.rows });
			};
			const onSnapshot = (snapshot: TerminalSnapshot) => {
				if (!snapshot.output) replaying = false;
				if (snapshot.lease !== lease) {
					lease = snapshot.lease;
					setSized(lease !== "other");
					latest.current.onLease?.(lease);
					if (lease !== "other") resize();
				}
				if (
					lease === "other" &&
					snapshot.cols &&
					snapshot.rows &&
					(snapshot.cols !== view.terminal.cols || snapshot.rows !== view.terminal.rows)
				)
					view.terminal.resize?.(snapshot.cols, snapshot.rows);
				onStatus(snapshot);
			};
			const applyFontSize = () => {
				const size = latest.current.fontSize;
				if (size === undefined || view.terminal.options.fontSize === size) return;
				view.terminal.options.fontSize = size;
				resize();
			};
			refit.current = () => {
				lease = "you";
				setSized(true);
				applyFontSize();
				resize();
			};

			let fitTimer: ReturnType<typeof setTimeout> | undefined;
			const observer = new ResizeObserver(() => {
				clearTimeout(fitTimer);
				fitTimer = setTimeout(resize, 0);
			});
			observer.observe(target);
			const retheme = () => {
				if (element.current) view.terminal.options.theme = terminalTheme(element.current);
			};
			const theme = new MutationObserver(retheme);
			theme.observe(document.documentElement, { attributes: true });
			const stopAppearance = subscribeTerminalAppearance(retheme);
			applyFontSize();
			resize();
			if (latest.current.takeFocus) view.terminal.focus();
			fontChanged.current = applyFontSize;

			const disposables = [
				view.terminal.onData(data => {
					echo?.input(data);
					type(latest.current.transform?.(data) ?? data);
				}),
				view.terminal.onBell?.(() => markTabOnBell(tabId)),
				view.terminal.onTitleChange?.(value => latest.current.onTitle?.(value)),
				view.terminal.parser?.registerOscHandler(
					52,
					osc52Handler({
						replaying: () => replaying,
						write: text => navigator.clipboard.writeText(text),
						onFailure: () => {
							if (osc52Warned) return;
							osc52Warned = true;
							toast({ variant: "warning", message: latest.current.t("panel.terminal.osc52Failed") });
						},
					}),
				),
				view.terminal.registerLinkProvider?.(
					pathLinkProvider({
						buffer: () => view.terminal.buffer?.active,
						cols: () => view.terminal.cols,
						exists: async path => (await verifyPath(path, tabId)) !== "missing",
						open: (event, path, line) => {
							if (isLinkClick(event, MAC)) void openLocalPath(path, tabId, line);
						},
					}),
				),
				echo,
			];

			const web = chromePlatform() === "web";
			let failed = false;
			void pollTerminal({
				id,
				request: async operation => {
					const snapshots = await request(operation);
					if (!snapshots && !web) failed = true;
					return snapshots;
				},
				write: output =>
					writeAsync(view, echo ? echo.output(output) : output, () => {
						if (output.length < TERMINAL_OUTPUT_BUDGET) replaying = false;
					}),
				onSnapshot,
				reset: () => {
					replaying = true;
					view.terminal.reset?.();
				},
				settled: () => {
					const buffer = view.terminal.buffer?.active;
					if (!buffer) return;
					for (let row = 0; row < view.terminal.rows; row += 1)
						if (
							buffer
								.getLine(buffer.viewportY + row)
								?.translateToString(true)
								.trim()
						)
							return;
					void window.omp.terminal.request(tabId, { action: "redraw", id }).catch(() => {});
				},
				probe: () => writeAsync(view, ""),
				hidden: () => document.visibilityState === "hidden",
				wedged: () => {
					if (!stopped) setScreen(count => count + 1);
				},
				stopped: () => stopped || failed,
			});

			cleanup = () => {
				refit.current = null;
				fontChanged.current = null;
				clearTimeout(fitTimer);
				observer.disconnect();
				target.removeEventListener(DICTATION_TEXT_EVENT, onDictated);
				theme.disconnect();
				stopAppearance();
				for (const item of disposables) item?.dispose();
				view.onUrl = undefined;
				view.terminal.dispose();
				if (handle.current === view) handle.current = null;
				setSearch(null);
			};
		})().catch(error => {
			if (!stopped) onError(String(error));
		});
		return () => {
			stopped = true;
			cleanup();
		};
	}, [tabId, id, mount, onStatus, onError, handle, predict, screen, latest]);

	useEffect(() => {
		if (props.fontSize !== undefined) fontChanged.current?.();
	}, [props.fontSize]);
	useEffect(() => {
		if (claimTick > 0) refit.current?.();
	}, [claimTick]);

	const onMouseDownCapture = (event: ReactMouseEvent) => {
		if (!WINDOWS || event.button !== 2 || event.ctrlKey) return;
		event.preventDefault();
		event.stopPropagation();
		handle.current?.terminal.focus();
	};
	const onContextMenu = (event: ReactMouseEvent) => {
		const view = handle.current;
		if (!view) return;
		const selection = Boolean(view.terminal.getSelection());
		if (WINDOWS && !event.ctrlKey) {
			event.preventDefault();
			if (selection) void copySelection(view, onError, true).then(() => view.terminal.clearSelection?.());
			else if (!exited) void pasteToTerminal(write, onError, true);
			return;
		}
		setMenuAt({ ...anchorFromEvent(event), selection });
	};
	const onDrop = async (event: DragEvent) => {
		const fromFiles = readFileDrag(event.dataTransfer);
		const files = [...event.dataTransfer.files];
		if (!fromFiles && files.length === 0) return;
		event.preventDefault();
		const paths = fromFiles
			? [fromFiles.path]
			: predict
				? []
				: await Promise.all(files.map(file => Promise.resolve(window.omp.fs.pathForFile(file)).catch(() => "")));
		const kind = shellKindOf(latest.current.shell, WINDOWS);
		const typed = paths
			.filter(Boolean)
			.map(path => shellQuote(path, kind))
			.join(" ");
		if (typed) await write(`${typed} `);
		handle.current?.terminal.focus();
	};

	const clearOp = (mode: "clear" | "reset") => () =>
		clearViewport(handle, mode, () => window.omp.terminal.request(tabId, { action: "clear", id }), onError);

	const items: ContextMenuItem[] = menuAt
		? ([
				{
					id: "copy",
					label: t("panel.terminal.copy"),
					icon: Copy,
					disabled: !menuAt.selection,
					shortcut: MAC ? "⌘C" : "⇧⌃C",
					onSelect: () => void copySelection(handle.current, onError, true),
				},
				{
					id: "paste",
					label: t("panel.terminal.paste"),
					icon: ClipboardPaste,
					disabled: exited,
					shortcut: MAC ? "⌘V" : "⇧⌃V",
					onSelect: () => void pasteToTerminal(write, onError, true),
				},
				{
					id: "select-all",
					label: t("panel.terminal.selectAll"),
					icon: TextSelect,
					onSelect: () => handle.current?.terminal.selectAll?.(),
				},
				search && {
					id: "find",
					label: t("panel.terminal.find.open"),
					icon: Search,
					shortcut: actionKbd("find", useUiStore.getState().keymapOverrides) || undefined,
					onSelect: () => setFinding(true),
				},
				...withLeadingSep(props.menu?.panes ?? []),
				{
					id: "clear",
					label: t("panel.terminal.clear"),
					icon: Eraser,
					separatorBefore: true,
					onSelect: clearOp("clear"),
				},
				{
					id: "reset",
					label: t("panel.terminal.reset"),
					icon: RotateCcw,
					tooltip: t("panel.terminal.resetHint"),
					onSelect: clearOp("reset"),
				},
				props.menu?.close && { ...props.menu.close, separatorBefore: true },
			].filter(Boolean) as ContextMenuItem[])
		: [];

	return (
		<div
			className="relative flex min-h-0 min-w-0 flex-1 flex-col"
			data-terminal-screen={id}
			onContextMenu={onContextMenu}
			onDragOver={event => {
				const types = [...event.dataTransfer.types];
				if (!types.includes("Files") && !types.includes(FILE_DRAG_TYPE)) return;
				event.preventDefault();
				event.dataTransfer.dropEffect = "copy";
			}}
			onDrop={event => void onDrop(event)}
			onFocusCapture={() => props.onFocusPane?.()}
			onMouseDownCapture={onMouseDownCapture}
		>
			<div
				aria-label={t("panel.terminal.title")}
				className={`min-h-0 min-w-0 flex-1 p-2 ${sized ? "overflow-hidden" : "overflow-auto"}`}
				data-terminal-viewport
				ref={element}
			/>
			{finding && search && (
				<TerminalFind
					onClose={() => {
						setFinding(false);
						handle.current?.terminal.focus();
					}}
					search={search}
				/>
			)}
			{menuAt && (
				<ContextMenu
					ariaLabel={t("panel.terminal.menu")}
					items={items}
					onClose={() => setMenuAt(null)}
					x={menuAt.x}
					y={menuAt.y}
				/>
			)}
		</div>
	);
}

/** Terminal tab labels (Orca FT2/FT8): user title → OSC title → shell → fallback, deduplicated with numbers. */
export function terminalLabels(
	sessions: readonly Pick<TerminalSnapshot, "id" | "title" | "shell">[],
	titles: Readonly<Record<string, string>>,
	fallback: (number: number) => string,
): string[] {
	const base = sessions.map(
		(session, index) => session.title || titles[session.id]?.trim() || session.shell || fallback(index + 1),
	);
	const seen = new Map<string, number>();
	return base.map(label => {
		if (base.filter(other => other === label).length < 2) return label;
		const count = (seen.get(label) ?? 0) + 1;
		seen.set(label, count);
		return `${label} ${count}`;
	});
}

const terminalNewSeen = { panel: 0, scratch: 0 };

/** One set of terminals: a tab's panel or, with `scratch`, the window's quick terminal. */
export function TerminalSet({ tabId, scratch = false }: { tabId: string; scratch?: boolean }) {
	const t = useT();
	const [sessions, setSessions] = useState<TerminalSnapshot[]>([]);
	const [layout, setLayout] = useState<TerminalPanes>(NO_PANES);
	const selected = focusedTerminal(layout);
	const select = useCallback((id: string | null) => setLayout(current => pickTerminal(current, id)), []);
	const [loading, setLoading] = useState(true);
	const [error, setError] = useState<string | null>(null);
	const [attempt, setAttempt] = useState(0);
	const handles = useRef(new Map<string, { current: TerminalMount | null }>());
	const handleFor = (id: string) => {
		const existing = handles.current.get(id);
		if (existing) return existing;
		const created = { current: null };
		handles.current.set(id, created);
		return created;
	};
	const selectedView = () => (selected ? handles.current.get(selected)?.current : null);
	const tabsRef = useRef<HTMLDivElement>(null);
	const keyboardSwitch = useRef(false);
	const focusAfterClose = useRef<string | null>(null);
	const [shells, setShells] = useState<TerminalShell[]>([]);
	const [titles, setTitles] = useState<Record<string, string>>({});
	const [renaming, setRenaming] = useState<{ id: string; value: string } | null>(null);
	const [closing, setClosing] = useState<{ index: number; fromKeys: boolean } | null>(null);
	const [commandsOpen, setCommandsOpen] = useState(false);
	const renameForm = useId();

	const expanded = useUiStore(s => s.terminalExpanded);
	const focusId = useUiStore(s => s.terminalFocusId);
	const asked = useUiStore(s => s.terminalNew);
	const compact = useCompactShell();
	const expandable = useShellMode() !== "phone" || expanded;
	const touch = useShellInput() === "touch";
	const tab = useTabsStore(state => state.tabs.find(item => item.id === tabId));
	const remote = tab?.device !== undefined;
	const hostPlatform = useHostView(tab?.device)?.platform;
	const commands = useTerminalCommandsStore(state => state.commands);

	const [keysOpen, setKeysOpen] = useState(() => currentShellMode() === "phone");
	const [fontScale, setFontScale] = useState(terminalFontScale);
	const [held, setHeld] = useState<HeldModifiers>({ ctrl: false, alt: false });
	const heldRef = useLatest(held);
	const [lease, setLease] = useState<TerminalLeaseState | undefined>();
	const [claimTick, setClaimTick] = useState(0);

	useEffect(() => subscribeTerminalAppearance(() => setFontScale(terminalFontScale())), []);
	useEffect(() => ensureTerminalCommands(), []);

	const changeFont = useCallback((change: "smaller" | "larger" | "reset") => {
		setTerminalFontScale(
			change === "reset"
				? FONT_SCALE_DEFAULT
				: terminalFontScale() + (change === "larger" ? 1 : -1) * FONT_SCALE_STEP,
		);
	}, []);
	const transform = useCallback(
		(data: string) => {
			const mods = heldRef.current;
			if (!mods.ctrl && !mods.alt) return data;
			if (isSingleKey(data)) {
				heldRef.current = { ctrl: false, alt: false };
				setHeld(heldRef.current);
			}
			return applyModifiers(data, mods);
		},
		[heldRef],
	);

	useEffect(() => {
		let live = true;
		void window.omp.terminal.shells(tabId).then(
			found => {
				if (live) setShells(found);
			},
			() => {},
		);
		return () => {
			live = false;
		};
	}, [tabId]);

	useLayoutEffect(() => {
		const target = focusAfterClose.current;
		if (target === null) return;
		focusAfterClose.current = null;
		const next =
			target === "new"
				? tabsRef.current?.parentElement?.querySelector<HTMLElement>("[data-terminal-new]")
				: tabsRef.current?.querySelector<HTMLElement>(`[data-terminal-tab="${target}"]`);
		next?.focus();
	});

	const runSessionOp = useCallback(async (op: Promise<TerminalSnapshot[]>) => {
		try {
			const result = await op;
			setSessions(result);
			setError(null);
			return result;
		} catch (cause) {
			setError(causeMessage(cause));
			return null;
		}
	}, []);
	const request = useCallback(
		(operation: TerminalOperation) => runSessionOp(window.omp.terminal.request(tabId, operation)),
		[runSessionOp, tabId],
	);
	const writeInput = useCallback(
		(target: string, data: string) => runSessionOp(writeTerminalInput(tabId, target, data)),
		[runSessionOp, tabId],
	);

	const createSession = useCallback(
		async (
			shell?: string,
			extra: { ssh?: SshTarget; title?: string; from?: string } = {},
		): Promise<TerminalSnapshot[] | null> => {
			const preferred =
				extra.ssh || shell ? shell : await window.omp.prefs.get(TERMINAL_SHELL_PREF).catch(() => undefined);
			return request({
				action: "create",
				cols: 80,
				rows: 24,
				...(typeof preferred === "string" && preferred ? { shell: preferred } : {}),
				...(extra.ssh ? { ssh: extra.ssh, title: extra.ssh.name } : {}),
				...(extra.title ? { title: extra.title } : {}),
				...(extra.from ? { from: extra.from } : {}),
			});
		},
		[request],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: attempt explicitly retries worker startup.
	useEffect(() => {
		let cancelled = false;
		setLoading(true);
		void (async () => {
			let result = await request({ action: "list", offsets: {} });
			if (cancelled) return;
			const nextAsked = useUiStore.getState().terminalNew;
			const pending =
				Boolean(nextAsked.scratch) === scratch && nextAsked.seq > terminalNewSeen[scratch ? "scratch" : "panel"];
			if (result?.length === 0 && !pending) {
				result = await createSession();
				if (cancelled) return;
			}
			select(result?.[0]?.id ?? null);
			setLoading(false);
		})();
		return () => {
			cancelled = true;
		};
	}, [request, createSession, attempt]);

	const onStatus = useCallback((snapshot: TerminalSnapshot) => {
		setSessions(previous => {
			const current = previous.find(item => item.id === snapshot.id);
			if ((["exited", "error", "exitCode", "title"] as const).every(k => current?.[k] === snapshot[k]))
				return previous;
			return previous.map(item => (item.id === snapshot.id ? { ...snapshot, output: "" } : item));
		});
	}, []);

	useEffect(() => {
		if (!focusId || !sessions.some(session => session.id === focusId)) return;
		select(focusId);
		useUiStore.setState({ terminalFocusId: null });
	}, [focusId, sessions, select]);

	const active = sessions.find(session => session.id === selected);

	const add = async (
		shell?: string,
		splitDir?: SplitDirection,
		extra: {
			ssh?: SshTarget;
			title?: string;
			input?: string | ((row: TerminalSnapshot) => string);
			from?: string;
		} = {},
	) => {
		const result = await createSession(shell, extra);
		const row = result?.at(-1);
		if (!row?.id) return;
		const input = typeof extra.input === "function" ? extra.input(row) : extra.input;
		if (input) void writeInput(row.id, input);
		keyboardSwitch.current = false;
		setLayout(current =>
			splitDir
				? splitTerminal(current, row.id, splitDir, extra.from ?? current.focus)
				: pickTerminal(current, row.id),
		);
	};

	const setKey = scratch ? "scratch" : "panel";
	// biome-ignore lint/correctness/useExhaustiveDependencies: a request is answered once, when the set can start a shell.
	useEffect(() => {
		if (loading || Boolean(asked.scratch) !== scratch || asked.seq <= terminalNewSeen[setKey]) return;
		if (!scratch && tabId !== useTabsStore.getState().activeTabId) return;
		terminalNewSeen[setKey] = asked.seq;
		void add(undefined, undefined, asked.ssh ? { ssh: asked.ssh } : {});
	}, [asked, loading]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: a session just chosen starts with nobody known to hold its size.
	useEffect(() => {
		setLease(undefined);
		setClaimTick(0);
	}, [selected]);

	const claim = async () => {
		if (selected && (await request({ action: "claim", id: selected }))) {
			setLease("you");
			setClaimTick(tick => tick + 1);
		}
	};

	const activeId = selected ?? sessions[0]?.id ?? "";
	const closeNow = async (index: number, fromKeys: boolean) => {
		const id = sessions[index]?.id;
		if (!id) return;
		const result = await request({ action: "close", id });
		if (!result) return;
		handles.current.delete(id);
		const survivor = result[Math.min(index, result.length - 1)]?.id ?? null;
		setTitles(current => omitKey(current, id));
		setLayout(current =>
			closeTerminal(
				current,
				id,
				result.map(session => session.id),
				survivor,
			),
		);
		if (id !== activeId) return;
		keyboardSwitch.current = fromKeys;
		if (fromKeys) focusAfterClose.current = survivor ?? "new";
	};

	const close = async (index: number) => {
		const session = sessions[index];
		if (!session) return;
		const focused = document.activeElement;
		const fromKeys = focused?.getAttribute("role") === "tab" && tabsRef.current?.contains(focused) === true;
		if (session.exited) return void (await closeNow(index, fromKeys));
		const { promise: deadline, resolve: giveUp } = Promise.withResolvers<null>();
		const timer = setTimeout(giveUp, BUSY_PROBE_MS, null);
		const answer = await Promise.race([
			window.omp.terminal.request(tabId, { action: "busy", id: session.id }).catch(() => null),
			deadline,
		]).finally(() => clearTimeout(timer));
		if (answer?.find(row => row.id === session.id)?.busy === false) await closeNow(index, fromKeys);
		else setClosing({ index, fromKeys });
	};

	const labels = terminalLabels(sessions, titles, number => t("panel.terminal.session", { number }));
	const rename = (id: string) => {
		const index = sessions.findIndex(session => session.id === id);
		setRenaming({ id, value: sessions[index]?.title ?? labels[index] ?? "" });
	};

	const folder = scratch ? undefined : tab?.cwd;
	const runCommand = (command: string) => {
		if (selected && !active?.exited) void writeInput(selected, commandInput(command));
		else void add(undefined, undefined, { input: commandInput(command) });
	};
	const commandItems: ContextMenuItem[] = [
		...commandsFor(commands, folder).map(item => ({
			id: `run-${item.id}`,
			label: item.label,
			description: item.command,
			onSelect: () => runCommand(item.command),
		})),
		{
			id: "commands-edit",
			label: t(commands.length ? "panel.terminal.commands.manage" : "panel.terminal.commands.addFirst"),
			icon: Pencil,
			separatorBefore: commands.length > 0,
			onSelect: () => setCommandsOpen(true),
		},
	];

	const sessionPath = scratch ? undefined : tab?.sessionPath;
	const moreItems = [
		...(shells.length > 1
			? shells.map(shell => ({
					id: shell.path,
					label: t("panel.terminal.newWith", { name: shell.name }),
					description: shell.path,
					onSelect: () => void add(shell.path),
				}))
			: []),
		sessionPath && {
			id: "resume",
			label: t("panel.terminal.resume"),
			tooltip: t("panel.terminal.resumeHint"),
			icon: SquareTerminal,
			separatorBefore: shells.length > 1,
			onSelect: () =>
				void add(undefined, undefined, {
					title: "omp",
					input: row =>
						commandInput(
							`omp --resume ${shellQuote(sessionPath, shellKindOf(row.shell, remote ? hostPlatform === "win32" : WINDOWS))}`,
						),
				}),
		},
	].filter(Boolean) as ContextMenuItem[];

	const clearSelected = () => {
		if (!selected) return;
		clearViewport(handles.current.get(selected), "clear", () => request({ action: "clear", id: selected }));
	};

	const headMenu: ContextMenuItem[] = compact
		? [
				...moreItems,
				...withLeadingSep(commandItems, moreItems.length > 0),
				{
					id: "clear",
					label: t("panel.terminal.clear"),
					icon: Trash2,
					separatorBefore: true,
					disabled: !selected,
					onSelect: clearSelected,
				},
			]
		: moreItems;

	const split = paneIds(layout.root).length > 1;
	const menuFor = (id: string): TerminalMenuExtra => ({
		panes: [
			{ id: "rename", label: t("panel.terminal.rename"), icon: Pencil, onSelect: () => rename(id) },
			{
				id: "split-right",
				label: t("panel.terminal.splitRight"),
				icon: Columns2,
				onSelect: () => void add(undefined, "right", { from: id }),
			},
			{
				id: "split-down",
				label: t("panel.terminal.splitDown"),
				icon: Rows2,
				onSelect: () => void add(undefined, "down", { from: id }),
			},
			split && {
				id: "unsplit",
				label: t("panel.terminal.unsplit"),
				icon: Square,
				onSelect: () => setLayout(current => unsplit(pickTerminal(current, id))),
			},
		].filter(Boolean) as ContextMenuItem[],
		close: {
			id: "close",
			label: t("panel.terminal.closeTerminal"),
			icon: X,
			danger: true,
			onSelect: () => void close(sessions.findIndex(session => session.id === id)),
		},
	});

	const pane = ({ id, left, top, width, height, edge }: PaneRect) => {
		const session = sessions.find(item => item.id === id);
		const focused = id === selected;
		return (
			<div
				className={cx(
					"absolute flex min-h-0 min-w-0 flex-col",
					edge === "left" && "border-l border-(--sc-line)",
					edge === "top" && "border-t border-(--sc-line)",
				)}
				style={{ left: `${left}%`, top: `${top}%`, width: `${width}%`, height: `${height}%` }}
				data-pane-focus={split && focused ? "" : undefined}
				data-terminal-pane={id}
				key={id}
			>
				<TerminalViewport
					claimTick={focused ? claimTick : 0}
					exited={Boolean(session?.exited)}
					fontSize={fontSizeFor(fontScale)}
					handle={handleFor(id)}
					id={id}
					key={`${id}:${attempt}`}
					menu={menuFor(id)}
					onError={setError}
					onFocusPane={() => !focused && select(id)}
					onLease={focused ? setLease : undefined}
					onStatus={onStatus}
					onTitle={title => setTitles(current => (current[id] === title ? current : { ...current, [id]: title }))}
					onZoom={changeFont}
					predict={remote}
					shell={session?.shell}
					tabId={tabId}
					takeFocus={focused && !keyboardSwitch.current}
					transform={transform}
				/>
			</div>
		);
	};

	const closingSession = closing ? sessions[closing.index] : undefined;

	return (
		<div className="flex min-h-0 min-w-0 flex-1 flex-col bg-(--sc-surface-sidebar)">
			<div
				className={cx(
					"flex min-h-(--sc-space-10) min-w-0 shrink-0 items-center border-b border-(--sc-line) px-3 py-2",
					touch ? "gap-2.5 [--hit-gap-x:10px]" : "gap-1",
					compact && "flex-wrap",
				)}
				data-terminal-head
			>
				<div className={cx("flex min-w-0 flex-1 items-center", compact && "basis-full")} ref={tabsRef}>
					<Tabs
						activeId={activeId}
						ariaLabel={t("panel.terminal.title")}
						className="min-w-0 flex-1"
						compact
						onChange={(id, via) => {
							keyboardSwitch.current = via === "key";
							select(id);
						}}
						tabs={sessions.map((session, index) => ({
							id: session.id,
							label: labels[index] ?? "",
							tooltip: labels[index],
							attrs: { "data-terminal-tab": session.id },
							className: "max-w-40",
							onDoubleClick: () => rename(session.id),
							onContextMenu: event => {
								event.preventDefault();
								rename(session.id);
							},
							onClose: () => void close(index),
							closeLabel: t("panel.terminal.closeFor", { name: labels[index] ?? "" }),
						}))}
						variant="pills"
					/>
				</div>
				<IconButton
					data-terminal-new
					icon={<Plus />}
					label={t("panel.terminal.new")}
					disabled={loading}
					onClick={() => void add()}
					size="sm"
				/>
				{headMenu.length > 0 && (
					<MenuButton
						data-terminal-more
						disabled={loading}
						icon={<ChevronDown />}
						items={headMenu}
						label={t(compact ? "panel.more" : "panel.terminal.newWithMenu")}
						size="sm"
					/>
				)}
				{!compact && (
					<MenuButton
						data-terminal-commands-menu
						disabled={loading}
						icon={<Bookmark />}
						items={commandItems}
						label={t("panel.terminal.commands.menu")}
						size="sm"
					/>
				)}
				<div
					className={cx(
						compact ? "contents" : "ml-auto flex shrink-0 items-center",
						!compact && (touch ? "gap-2.5" : "gap-0.5"),
					)}
				>
					{touch && (
						<IconButton
							data-terminal-keys-toggle
							icon={<Keyboard />}
							label={t(keysOpen ? "panel.terminal.keysHide" : "panel.terminal.keysShow")}
							onClick={() => setKeysOpen(open => !open)}
							pressed={keysOpen}
							size="sm"
						/>
					)}
					{!scratch && (
						<AddToChatButton
							disabled={!selected}
							read={() => selectedView()?.terminal.getSelection() ?? ""}
							tabId={tabId}
						/>
					)}
					<IconButton
						icon={<Copy />}
						label={t("panel.terminal.copy")}
						disabled={!selected}
						onClick={() => void copySelection(selectedView(), setError)}
						size="sm"
					/>
					<IconButton
						icon={<ClipboardPaste />}
						label={t("panel.terminal.paste")}
						disabled={!selected || active?.exited}
						onClick={() =>
							void pasteToTerminal(text => (selected ? writeInput(selected, text) : undefined), setError)
						}
						size="sm"
					/>
					{!compact && (
						<IconButton
							icon={<Trash2 />}
							label={t("panel.terminal.clear")}
							disabled={!selected}
							onClick={clearSelected}
							size="sm"
						/>
					)}
					{expandable && !scratch && (
						<PanelExpandButton
							expanded={expanded}
							onToggle={() => useUiStore.setState({ terminalExpanded: !expanded })}
						/>
					)}
				</div>
			</div>
			{error && (
				<PanelErrorBanner
					error={error}
					onRetry={() => setAttempt(value => value + 1)}
					title={t("panel.terminal.failed")}
				/>
			)}
			{lease === "other" && (
				<div data-terminal-lease>
					<Banner
						actions={
							<Button data-terminal-lease-claim onClick={() => void claim()} size="sm" variant="secondary">
								{t("panel.terminal.lease.claim")}
							</Button>
						}
						className="mx-3 mt-3"
						live
					>
						{t("panel.terminal.lease.other")}
					</Banner>
				</div>
			)}
			{loading ? (
				<Spinner className="p-3" label={t("panel.terminal.starting")} size="sm" />
			) : selected && layout.root ? (
				<div
					className="relative min-h-0 min-w-0 flex-1"
					data-terminal-panes={paneIds(layout.root).length}
					data-terminal-split={layout.root.kind === "split" ? layout.root.direction : undefined}
				>
					{paneRects(layout.root, compact).map(pane)}
				</div>
			) : (
				<EmptyState
					icon={<TerminalIcon />}
					size="sm"
					title={t("panel.terminal.empty")}
					actions={
						<Button icon={<Plus />} onClick={() => void add()} size="sm" variant="secondary">
							{t("panel.terminal.new")}
						</Button>
					}
				/>
			)}
			{touch && keysOpen && selected && !loading && (
				<TerminalKeyBar
					disabled={Boolean(active?.exited)}
					fontScale={fontScale}
					held={held}
					onFontScale={changeFont}
					onKey={key => {
						if (key.data !== undefined && selected) void writeInput(selected, transform(key.data));
					}}
					onModifier={modifier => setHeld(previous => ({ ...previous, [modifier]: !previous[modifier] }))}
				/>
			)}
			{active?.exited && (
				<div
					role="status"
					className="flex min-w-0 shrink-0 items-start justify-between gap-2 border-t border-(--sc-line-strong) px-3 py-2 text-sc-xs text-(--sc-text-muted)"
				>
					<span className="min-w-0 flex-1 break-words">
						{active.error || t("panel.terminal.exited", { code: active.exitCode ?? "—" })}
					</span>
					<Button
						icon={<RotateCw />}
						onClick={() => selected && void request({ action: "restart", id: selected })}
						size="sm"
					>
						{t("panel.terminal.restart")}
					</Button>
				</div>
			)}
			<ConfirmDialog
				confirmLabel={t("panel.terminal.closeRunning.confirm")}
				consequence={t("panel.terminal.closeRunning.message", {
					name: closing ? (labels[closing.index] ?? "") : "",
				})}
				onCancel={() => setClosing(null)}
				onConfirm={() => {
					const pending = closing;
					setClosing(null);
					if (pending && closingSession && sessions[pending.index]?.id === closingSession.id)
						void closeNow(pending.index, pending.fromKeys);
				}}
				open={closing !== null}
				title={t("panel.terminal.closeRunning.title")}
			/>
			<Modal
				footer={
					<>
						<Button onClick={() => setRenaming(null)} type="button" variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button form={renameForm} type="submit" variant="primary">
							{t("rename.submit")}
						</Button>
					</>
				}
				onClose={() => setRenaming(null)}
				open={renaming !== null}
				size="sm"
				title={t("panel.terminal.renameTitle")}
			>
				<form
					id={renameForm}
					onSubmit={event => {
						event.preventDefault();
						if (renaming) void request({ action: "rename", id: renaming.id, title: renaming.value });
						setRenaming(null);
					}}
				>
					<Input
						autoFocus
						hint={t("panel.terminal.renameHint")}
						label={t("panel.terminal.renameLabel")}
						maxLength={200}
						onChange={event => setRenaming(current => current && { ...current, value: event.target.value })}
						value={renaming?.value ?? ""}
					/>
				</form>
			</Modal>
			<TerminalCommandsDialog
				device={tab?.device}
				folder={folder}
				onClose={() => setCommandsOpen(false)}
				open={commandsOpen}
			/>
		</div>
	);
}

export function TerminalPanel() {
	const t = useT();
	const runtime = useSessionRuntime();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtime?.tabId ?? activeTabId;
	if (!tabId) return <EmptyState icon={<TerminalIcon />} size="sm" title={t("panel.terminal.noTab")} />;
	return <TerminalSet key={tabId} tabId={tabId} />;
}
