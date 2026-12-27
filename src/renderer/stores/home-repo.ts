/**
 * The home repo page's state (src/shared/home-repo.ts is the contract): the connection, the document list, the open
 * document and what was typed into it. It outlives the page, so coming back paints what was there at once.
 * Loaded with the page or the command palette, never on the first screen.
 */
import { create } from "zustand";
import type {
	HomeChanged,
	HomeErrorCode,
	HomeManage,
	HomeNode,
	HomeRead,
	HomeReadResult,
	HomeRepository,
	HomeSnapshot,
} from "../../shared/home-repo";
import { type MergePart, merge3, mergedText } from "../components/home-repo/merge3";

export type HomeView = "document" | "graph" | "inbox";
export type HomeInboxTab = "proposals" | "history" | "conflicts" | "gaps";

const ERROR_CODES: readonly HomeErrorCode[] = [
	"not_connected",
	"auth_required",
	"forbidden",
	"offline",
	"index_rebuilding",
	"revision_conflict",
	"invalid_path",
	"secret_detected",
	"too_large",
	"remote_rejected",
	"disk_full",
	"curator_busy",
];

/** The contract's code in a fault that crossed the core or a paired link as an error message. */
export function homeError(error: unknown): HomeErrorCode | null {
	const message = error instanceof Error ? error.message : String(error);
	return ERROR_CODES.find(code => new RegExp(`\\b${code}\\b`).test(message)) ?? null;
}

type ReadOp = HomeRead["op"];
type AnswerTo<Op extends ReadOp, Result> = Result extends { op: infer Ops } ? (Op extends Ops ? Result : never) : never;
export type HomeReadOf<Op extends ReadOp> = AnswerTo<Op, HomeReadResult>;

/** One read, typed by its request. */
export async function readHome<Request extends HomeRead>(request: Request): Promise<HomeReadOf<Request["op"]>> {
	const reply = await window.omp.homeRepo.read(request);
	if (reply?.op !== request.op) throw new Error("not_connected");
	return reply as HomeReadOf<Request["op"]>;
}

export interface HomeDocument {
	path: string;
	blob: string;
	markdown: string;
	indexError?: "frontmatter";
}

/** Typed text that is not in the repository yet, over the version it was typed on. */
export interface HomeDraft {
	text: string;
	base: HomeDocument;
}

/** A save that met another version of the document, with nobody's lines dropped. */
export interface HomeSaveClash {
	path: string;
	parts: MergePart[];
	theirs: HomeDocument;
}

export interface HomePanes {
	left: number;
	right: number;
	leftOpen: boolean;
	rightOpen: boolean;
}

interface HomeMarks {
	favourites: string[];
	recents: string[];
}

const PANES_KEY = "omp.home.panes";
const MARKS_KEY = "omp.home.marks";
const RECENT_LIMIT = 8;
const TREE_PAGE = 5000;
export const PANE_LIMITS = { left: { min: 220, max: 260 }, right: { min: 240, max: 300 } } as const;
const DEFAULT_PANES: HomePanes = { left: 232, right: 248, leftOpen: true, rightOpen: true };

function stored(key: string): unknown {
	try {
		return JSON.parse(localStorage.getItem(key) ?? "null");
	} catch {
		return null;
	}
}

function keep(key: string, value: unknown): void {
	try {
		localStorage.setItem(key, JSON.stringify(value));
	} catch {
		// Best effort: the marks stay for this window.
	}
}

const paths = (value: unknown): string[] =>
	Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];

const paneWidth = (value: unknown, side: keyof typeof PANE_LIMITS): number =>
	typeof value === "number" && Number.isFinite(value)
		? Math.min(PANE_LIMITS[side].max, Math.max(PANE_LIMITS[side].min, Math.round(value)))
		: DEFAULT_PANES[side];

function storedPanes(): HomePanes {
	const saved = (stored(PANES_KEY) ?? {}) as Partial<Record<keyof HomePanes, unknown>>;
	return {
		left: paneWidth(saved.left, "left"),
		right: paneWidth(saved.right, "right"),
		leftOpen: saved.leftOpen !== false,
		rightOpen: saved.rightOpen !== false,
	};
}

function storedMarks(binding: string): HomeMarks {
	const all = stored(MARKS_KEY) as Record<string, Partial<HomeMarks>> | null;
	const saved = all && typeof all === "object" ? all[binding] : undefined;
	return { favourites: paths(saved?.favourites), recents: paths(saved?.recents) };
}

interface HomeRepoState {
	/** `unknown` until the first status answer; `failed` when none came. */
	phase: "unknown" | "failed" | "disconnected" | "connected";
	failure: unknown;
	snapshot: HomeSnapshot | null;
	repository: HomeRepository | null;
	nodes: HomeNode[];
	/** The list answered at least once for this repository. */
	listed: boolean;
	truncated: boolean;
	path: string | null;
	/** Heading to show once the document is on screen. */
	heading: string | null;
	back: string[];
	forward: string[];
	/** The last read of each open document, newest last. */
	documents: Record<string, HomeDocument>;
	documentFailure: { path: string; error: unknown } | null;
	drafts: Record<string, HomeDraft>;
	saving: Record<string, true>;
	saveFailure: { path: string; error: unknown } | null;
	clash: HomeSaveClash | null;
	editing: boolean;
	view: HomeView;
	inboxTab: HomeInboxTab;
	/** The commit whose changes show in the history. */
	commit: string | null;
	marks: HomeMarks;
	panes: HomePanes;

	/** Subscribe (once) and read the connection and the list again. */
	refresh: () => Promise<void>;
	open: (path: string, heading?: string) => void;
	step: (direction: "back" | "forward") => void;
	show: (view: HomeView, tab?: HomeInboxTab, commit?: string | null) => void;
	setEditing: (editing: boolean) => void;
	edit: (path: string, text: string) => void;
	discard: (path: string) => void;
	/** Writes one document's typed text; true once the repository holds it. */
	save: (path: string) => Promise<boolean>;
	saveAll: () => void;
	resolveClash: (text: string) => Promise<boolean>;
	create: (path: string, markdown: string) => Promise<void>;
	rename: (path: string, to: string) => Promise<void>;
	/** One owner action; the snapshot it answers is taken over. */
	manage: (request: HomeManage) => Promise<void>;
	toggleFavourite: (path: string) => void;
	setPanes: (panes: Partial<HomePanes>) => void;
	headingShown: () => void;
	reset: () => void;
}

const EMPTY = {
	nodes: [],
	listed: false,
	truncated: false,
	path: null,
	heading: null,
	back: [],
	forward: [],
	documents: {},
	documentFailure: null,
	drafts: {},
	saving: {},
	saveFailure: null,
	clash: null,
	editing: false,
	commit: null,
} satisfies Partial<HomeRepoState>;

/** Documents kept in memory besides the ones with typed text. */
const DOCUMENT_LIMIT = 24;

function without<T>(record: Record<string, T>, key: string): Record<string, T> {
	const { [key]: _gone, ...rest } = record;
	return rest;
}

let unsubscribe: (() => void) | null = null;
/** Answers of an earlier repository, or of before a reset, are dropped. */
let era = 0;
let listRead: Promise<void> | null = null;
let listAgain = false;

export const useHomeRepoStore = create<HomeRepoState>()((set, get) => {
	const saveMarks = (marks: HomeMarks) => {
		set({ marks });
		const binding = get().snapshot?.binding;
		if (!binding) return;
		const all = stored(MARKS_KEY);
		keep(MARKS_KEY, { ...(all && typeof all === "object" ? all : {}), [binding]: marks });
	};

	const readList = (): Promise<void> => {
		if (listRead) {
			listAgain = true;
			return listRead;
		}
		const at = era;
		const run = async () => {
			do {
				listAgain = false;
				const nodes: HomeNode[] = [];
				let truncated = false;
				do {
					const page = await readHome({ op: "tree", limit: TREE_PAGE, offset: nodes.length });
					if (at !== era) return;
					nodes.push(...page.documents);
					truncated = page.truncated && page.documents.length > 0;
				} while (truncated && nodes.length < 100_000);
				set({ nodes, truncated, listed: true });
				const { path, marks } = get();
				if (path === null) {
					const known = new Set(nodes.map(node => node.path));
					const first = [...marks.recents, "index.md", "AGENTS.md", nodes[0]?.path ?? ""].find(item =>
						known.has(item),
					);
					if (first) {
						set({ path: first });
						void readDocument(first);
					}
				}
			} while (listAgain);
		};
		const mine = run().finally(() => {
			// Another repository's list may have started since.
			if (listRead === mine) listRead = null;
		});
		listRead = mine;
		return mine;
	};

	const readDocument = async (path: string): Promise<void> => {
		const at = era;
		try {
			const { blob, markdown, indexError } = await readHome({ op: "document", path });
			if (at !== era) return;
			set(state => {
				const documents = { ...without(state.documents, path), [path]: { path, blob, markdown, indexError } };
				for (const old of Object.keys(documents)) {
					if (Object.keys(documents).length <= DOCUMENT_LIMIT) break;
					if (old !== state.path) delete documents[old];
				}
				return {
					documents,
					documentFailure: state.documentFailure?.path === path ? null : state.documentFailure,
				};
			});
		} catch (error) {
			if (at === era) set({ documentFailure: { path, error } });
		}
	};

	const adopt = (snapshot: HomeSnapshot | null, repository?: HomeRepository | null) => {
		const before = get().snapshot;
		if (!snapshot) {
			era++;
			set({
				...EMPTY,
				phase: "disconnected",
				snapshot: null,
				repository: null,
				marks: { favourites: [], recents: [] },
			});
			return;
		}
		if (before?.binding === snapshot.binding && snapshot.generation < before.generation) return;
		if (before?.binding !== snapshot.binding) {
			era++;
			listRead = null;
			set({ ...EMPTY, marks: storedMarks(snapshot.binding) });
		}
		set({
			phase: "connected",
			failure: null,
			snapshot,
			...(repository === undefined ? {} : { repository }),
		});
		const moved =
			before?.binding !== snapshot.binding ||
			before.head !== snapshot.head ||
			before.indexReady !== snapshot.indexReady ||
			!get().listed;
		if (!moved) return;
		void readList().catch((error: unknown) => {
			// An index being built announces itself when it is ready.
			if (homeError(error) !== "index_rebuilding") set({ failure: error });
		});
		const { path } = get();
		if (path) void readDocument(path);
	};

	const readStatus = async (): Promise<void> => {
		const at = era;
		try {
			const { snapshot, repository } = await readHome({ op: "status" });
			if (at === era) adopt(snapshot, repository);
		} catch (error) {
			if (at !== era) return;
			if (homeError(error) === "not_connected") adopt(null);
			else set(state => ({ failure: error, phase: state.phase === "unknown" ? "failed" : state.phase }));
		}
	};

	const onChanged = (event: HomeChanged) => {
		// Another computer's repository: this page shows this computer's binding.
		if (event.ownerDevice) return;
		const { snapshot } = get();
		if (snapshot?.binding === event.binding && event.generation <= snapshot.generation) return;
		if (snapshot?.binding === event.binding && event.generation === snapshot.generation + 1) adopt(event);
		else void readStatus();
	};

	const write = async (path: string, text: string, base: HomeDocument): Promise<boolean> => {
		const at = era;
		set(state => ({ saving: { ...state.saving, [path]: true }, saveFailure: null }));
		try {
			const { blob, snapshot } = await window.omp.homeRepo.save({
				opId: crypto.randomUUID(),
				path,
				expectedBlob: base.blob,
				markdown: text,
			});
			if (at !== era) return true;
			const saved: HomeDocument = { path, blob, markdown: text };
			set(state => {
				const draft = state.drafts[path];
				return {
					documents: { ...state.documents, [path]: saved },
					// Words typed while the save was on its way stay typed, now over the saved text.
					drafts:
						!draft || draft.text === text
							? without(state.drafts, path)
							: { ...state.drafts, [path]: { ...draft, base: saved } },
					clash: state.clash?.path === path ? null : state.clash,
				};
			});
			adopt(snapshot);
			return true;
		} catch (error) {
			if (at !== era) return false;
			if (homeError(error) !== "revision_conflict") {
				set({ saveFailure: { path, error } });
				return false;
			}
			const theirs = await readHome({ op: "document", path }).catch(() => null);
			if (at !== era) return false;
			if (!theirs || theirs.blob === base.blob) {
				// The same text, refused: the repository itself holds a conflict on this document.
				set({ saveFailure: { path, error } });
				return false;
			}
			const document: HomeDocument = { path, blob: theirs.blob, markdown: theirs.markdown };
			const parts = merge3(base.markdown, text, theirs.markdown);
			const joined = mergedText(parts, []);
			if (joined === null) {
				set({ clash: { path, parts, theirs: document } });
				return false;
			}
			set(state => ({
				documents: { ...state.documents, [path]: document },
				drafts: { ...state.drafts, [path]: { text: joined, base: document } },
			}));
			if (joined !== theirs.markdown) return write(path, joined, document);
			get().discard(path);
			return true;
		} finally {
			set(state => ({ saving: without(state.saving, path) }));
			const { path: shown, editing, drafts, saveFailure, clash } = get();
			// Words typed during the save of a document that was left since have no other moment to be written.
			if (drafts[path] && !(editing && shown === path) && !saveFailure && !clash) void get().save(path);
		}
	};

	const goTo = (path: string, heading: string | null) => {
		const { path: from, marks, drafts, snapshot } = get();
		if (from && from !== path && drafts[from]) void get().save(from);
		set({ path, heading, view: "document" });
		if (snapshot)
			saveMarks({
				...marks,
				recents: [path, ...marks.recents.filter(item => item !== path)].slice(0, RECENT_LIMIT),
			});
		void readDocument(path);
	};

	return {
		phase: "unknown",
		failure: null,
		snapshot: null,
		repository: null,
		...EMPTY,
		view: "document",
		inboxTab: "proposals",
		marks: { favourites: [], recents: [] },
		panes: storedPanes(),

		refresh: async () => {
			unsubscribe ??= window.omp.homeRepo.onChanged(onChanged) ?? null;
			await readStatus();
		},
		open: (path, heading) => {
			const { path: from, back } = get();
			if (from && from !== path) set({ back: [...back, from].slice(-50), forward: [] });
			goTo(path, heading ?? null);
		},
		step: direction => {
			const { path, back, forward } = get();
			const next = direction === "back" ? back.at(-1) : forward.at(-1);
			if (!next) return;
			const here = path ? [path] : [];
			if (direction === "back") set({ back: back.slice(0, -1), forward: [...forward, ...here] });
			else set({ forward: forward.slice(0, -1), back: [...back, ...here] });
			goTo(next, null);
		},
		show: (view, tab, commit) =>
			set(state => ({
				view,
				inboxTab: tab ?? state.inboxTab,
				commit: commit === undefined ? state.commit : commit,
			})),
		setEditing: editing => {
			const { path, drafts } = get();
			set({ editing });
			if (!editing && path && drafts[path]) void get().save(path);
		},
		edit: (path, text) =>
			set(state => {
				const base = state.drafts[path]?.base ?? state.documents[path];
				if (!base) return state;
				return {
					drafts:
						text === base.markdown ? without(state.drafts, path) : { ...state.drafts, [path]: { text, base } },
				};
			}),
		discard: path =>
			set(state => ({
				drafts: without(state.drafts, path),
				clash: state.clash?.path === path ? null : state.clash,
				saveFailure: state.saveFailure?.path === path ? null : state.saveFailure,
			})),
		save: async path => {
			const { drafts, saving, clash } = get();
			const draft = drafts[path];
			if (!draft) return true;
			// One save at a time: what was typed meanwhile is written by the next one.
			if (saving[path] || clash?.path === path) return false;
			return write(path, draft.text, draft.base);
		},
		saveAll: () => {
			for (const path of Object.keys(get().drafts)) void get().save(path);
		},
		resolveClash: async text => {
			const { clash } = get();
			if (!clash) return true;
			const { path, theirs } = clash;
			set(state => ({
				clash: null,
				documents: { ...state.documents, [path]: theirs },
				drafts: { ...state.drafts, [path]: { text, base: theirs } },
			}));
			return write(path, text, theirs);
		},
		create: async (path, markdown) => {
			const { blob, snapshot } = await window.omp.homeRepo.save({
				opId: crypto.randomUUID(),
				path,
				expectedBlob: null,
				markdown,
			});
			set(state => ({ documents: { ...state.documents, [path]: { path, blob, markdown } }, editing: true }));
			adopt(snapshot);
			get().open(path);
		},
		rename: async (path, to) => {
			const document = get().drafts[path]?.base ?? get().documents[path];
			if (!document) throw new Error("revision_conflict");
			const markdown = get().drafts[path]?.text ?? document.markdown;
			const { blob, snapshot } = await window.omp.homeRepo.save({
				opId: crypto.randomUUID(),
				path: to,
				expectedBlob: document.blob,
				markdown,
				renameFrom: path,
			});
			const moved = (list: string[]) => list.map(item => (item === path ? to : item));
			set(state => ({
				documents: { ...without(state.documents, path), [to]: { path: to, blob, markdown } },
				drafts: without(state.drafts, path),
				path: state.path === path ? to : state.path,
				back: moved(state.back),
				forward: moved(state.forward),
			}));
			const { marks } = get();
			saveMarks({ favourites: moved(marks.favourites), recents: moved(marks.recents) });
			adopt(snapshot);
		},
		manage: async request => {
			const { snapshot } = await window.omp.homeRepo.manage(request);
			adopt(snapshot);
			// A new connection also names its repository.
			if (request.op === "connect" || request.op === "create") await readStatus();
		},
		toggleFavourite: path => {
			const { marks } = get();
			const on = marks.favourites.includes(path);
			saveMarks({
				...marks,
				favourites: on ? marks.favourites.filter(item => item !== path) : [...marks.favourites, path],
			});
		},
		setPanes: panes => {
			const next = { ...get().panes, ...panes };
			next.left = paneWidth(next.left, "left");
			next.right = paneWidth(next.right, "right");
			set({ panes: next });
			keep(PANES_KEY, next);
		},
		headingShown: () => set({ heading: null }),
		reset: () => {
			unsubscribe?.();
			unsubscribe = null;
			era++;
			listRead = null;
			set({
				...EMPTY,
				phase: "unknown",
				failure: null,
				snapshot: null,
				repository: null,
				view: "document",
				inboxTab: "proposals",
				marks: { favourites: [], recents: [] },
				panes: storedPanes(),
			});
		},
	};
});
