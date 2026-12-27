/**
 * The home repo page's state (src/shared/home-repo.ts is the contract): the connection, the document list, the open
 * document and what was typed into it. It outlives the page, so coming back paints what was there at once.
 * Loaded with the page or the command palette, never on the first screen.
 */
import { create } from "zustand";
import type {
	HomeBlocked,
	HomeChanged,
	HomeConflict,
	HomeErrorCode,
	HomeManage,
	HomeManageSuccess,
	HomeNode,
	HomeRead,
	HomeReadResult,
	HomeRefusal,
	HomeRepository,
	HomeSave,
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

/** Only the code belongs in a thrown message or a toast. Details stay on the home page. */
class FileRefusal extends Error {
	constructor(
		code: HomeErrorCode,
		readonly blocked: HomeBlocked,
	) {
		super(code);
	}
}

export function homeBlocked(error: unknown): HomeBlocked | null {
	return error instanceof FileRefusal ? error.blocked : null;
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
	blocked: HomeBlocked | null;
	repository: HomeRepository | null;
	pendingRepository: string | null;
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
	/** Saves the text a conflict with GitHub was settled with; what was typed before it is part of that text. */
	resolveConflict: (conflict: HomeConflict, markdown: string) => Promise<void>;
	create: (path: string, markdown: string) => Promise<void>;
	rename: (path: string, to: string) => Promise<void>;
	/** One owner action; the snapshot it answers is taken over. */
	manage: (request: HomeManage) => Promise<HomeManageSuccess | undefined>;
	toggleFavourite: (path: string) => void;
	setPanes: (panes: Partial<HomePanes>) => void;
	headingShown: () => void;
	reset: () => void;
}

const EMPTY = {
	blocked: null,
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
/** How often one save joins another device's newer version before it asks the person to try again. */
const CONFLICT_RETRIES = 3;

function without<T>(record: Record<string, T>, key: string): Record<string, T> {
	const { [key]: _gone, ...rest } = record;
	return rest;
}

/** No newer draft means the incoming document stands as it is. */
function joinDraft(base: string, latest: string | undefined, incoming: string) {
	const parts = latest === undefined ? [] : merge3(base, latest, incoming);
	return { parts, joined: latest === undefined ? incoming : mergedText(parts, []) };
}

let unsubscribe: (() => void) | null = null;
/** Answers of an earlier repository, or of before a reset, are dropped. */
let era = 0;
/** Account and role changes can trigger overlapping status reads at one repository generation. */
let statusRead = 0;
let listRead: Promise<void> | null = null;
let listAgain = false;
/** The newest read of each document. An answer that a later read or a save has overtaken is dropped. */
const documentReads = new Map<string, number>();
let reads = 0;
function newestRead(path: string): number {
	documentReads.set(path, ++reads);
	return reads;
}

export const useHomeRepoStore = create<HomeRepoState>()((set, get) => {
	// A paired computer can switch the binding while this window is editing.
	// Keep unpublished drafts in memory only, for the same repository's return.
	const parked = new Map<string, Pick<HomeRepoState, "drafts" | "clash">>();
	// A rejected save is private to this window. A background sync cannot clear it.
	let refusedSave: { path: string; blocked: HomeBlocked } | null = null;
	const mutation = async <T extends { snapshot: HomeSnapshot | null }>(
		at: number | null,
		reply: Promise<T | HomeRefusal>,
		path?: string,
	): Promise<T> => {
		const result = await reply;
		if ("error" in result) {
			if (at === era && get().snapshot) {
				if (path !== undefined) refusedSave = { path, blocked: result.blocked };
				set({ blocked: result.blocked });
			}
			throw new FileRefusal(result.error, result.blocked);
		}
		if (
			at === era &&
			path !== undefined &&
			refusedSave &&
			(refusedSave.path === path || !get().drafts[refusedSave.path])
		) {
			// A new file can be retried under a different name. The change event
			// can also arrive before this successful reply.
			refusedSave = null;
			set({ blocked: get().snapshot?.blocked ?? null });
		}
		return result;
	};
	const saveFile = (at: number, request: HomeSave) =>
		mutation(at, window.omp.homeRepo.save(request), request.renameFrom ?? request.path);
	const binding = () => {
		const id = get().snapshot?.binding;
		if (!id) throw new Error("not_connected");
		return id;
	};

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
					const page = await readHome({ op: "tree", binding: binding(), limit: TREE_PAGE, offset: nodes.length });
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
		const mine = newestRead(path);
		const current = () => at === era && documentReads.get(path) === mine;
		try {
			const { blob, markdown, indexError } = await readHome({ op: "document", path, binding: binding() });
			if (!current()) return;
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
			if (current()) set({ documentFailure: { path, error } });
		}
	};

	const adopt = (snapshot: HomeSnapshot | null, status?: HomeReadOf<"status">) => {
		const { snapshot: before, drafts, clash } = get();
		const changed = before?.binding !== snapshot?.binding;
		if (changed) {
			if (before && Object.keys(drafts).length) parked.set(before.binding, { drafts, clash });
			era++;
			listRead = null;
			refusedSave = null;
		}
		if (!snapshot) {
			set({
				...EMPTY,
				phase: "disconnected",
				failure: null,
				snapshot: null,
				repository: null,
				pendingRepository: status?.pendingRepository ?? null,
				marks: { favourites: [], recents: [] },
			});
			return;
		}
		const details = status
			? { repository: status.repository, pendingRepository: status.pendingRepository ?? null }
			: {};
		if (before?.binding === snapshot.binding) {
			// Only status knows the active model and automation counters. A save or push can overtake it.
			if (snapshot.generation < before.generation) {
				if (status) set({ ...details, snapshot: { ...before, curator: snapshot.curator ?? before.curator } });
				return;
			}
			if (!status) {
				snapshot = {
					...snapshot,
					curator: snapshot.curator ?? before.curator,
					automation: snapshot.automation ?? before.automation,
				};
				// An automatic run can rotate the pool or finish a sync without changing settings.
				if (
					snapshot.pendingProposals < before.pendingProposals ||
					(get().view === "inbox" && snapshot.sync === "clean" && snapshot.generation > before.generation)
				)
					void readStatus();
			}
		}
		set({
			...(changed && { ...EMPTY, ...parked.get(snapshot.binding), marks: storedMarks(snapshot.binding) }),
			phase: "connected",
			failure: null,
			snapshot,
			blocked: snapshot.blocked ?? refusedSave?.blocked ?? null,
			...details,
		});
		if (changed) parked.delete(snapshot.binding);
		const moved =
			before?.binding !== snapshot.binding ||
			// A save, an edit outside the app and a new index raise this alone: the head moves with a push.
			before.generation !== snapshot.generation ||
			before.head !== snapshot.head ||
			before.indexReady !== snapshot.indexReady ||
			!get().listed;
		if (!moved) return;
		const at = era;
		void readList().catch((error: unknown) => {
			// An index being built announces itself when it is ready.
			if (at === era && homeError(error) !== "index_rebuilding") set({ failure: error });
		});
		const { path } = get();
		if (path) void readDocument(path);
	};

	const readStatus = async (): Promise<void> => {
		const at = era;
		const mine = ++statusRead;
		try {
			const status = await readHome({ op: "status" });
			if (at === era && mine === statusRead) adopt(status.snapshot, status);
		} catch (error) {
			if (at !== era || mine !== statusRead) return;
			if (homeError(error) === "not_connected") adopt(null);
			else set(state => ({ failure: error, phase: state.phase === "unknown" ? "failed" : state.phase }));
		}
	};

	const onChanged = (event: HomeChanged) => {
		// Another computer's repository: this page shows this computer's binding.
		if (event.ownerDevice) return;
		if ("bindingChanged" in event) return void readStatus();
		const { snapshot } = get();
		if (snapshot?.binding === event.binding && event.generation <= snapshot.generation) return;
		// The cross-device change event never includes paths. A status read
		// rechecks the current binding and read permission for diagnostics.
		if (
			event.sync === "blocked" ||
			snapshot?.binding !== event.binding ||
			event.generation !== snapshot.generation + 1
		)
			return void readStatus();
		adopt(event);
	};

	/** Takes over what a save answered. A change that overtook the answer is in no read that still counts: read it. */
	const adoptSave = (path: string, snapshot: HomeSnapshot) => {
		adopt(snapshot);
		const now = get().snapshot;
		if (now?.binding === snapshot.binding && now.generation > snapshot.generation) void readDocument(path);
	};

	/** Saves one text over the version it was typed on, joining what another device saved first. */
	const saveText = async (path: string, text: string, base: HomeDocument, at: number): Promise<boolean> => {
		const target = binding();
		for (let retries = 0; ; retries++) {
			try {
				const { blob, snapshot } = await saveFile(at, {
					opId: crypto.randomUUID(),
					binding: target,
					path,
					expectedBlob: base.blob,
					markdown: text,
				});
				if (at !== era) return true;
				const saved: HomeDocument = { path, blob, markdown: text };
				newestRead(path);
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
				adoptSave(path, snapshot);
				return true;
			} catch (error) {
				if (at !== era) return false;
				if (homeError(error) !== "revision_conflict" || retries === CONFLICT_RETRIES) {
					set({ saveFailure: { path, error } });
					return false;
				}
				const mine = newestRead(path);
				const theirs = await readHome({ op: "document", path, binding: target }).catch(() => null);
				if (at !== era) return false;
				if (!theirs || theirs.blob === base.blob) {
					// The same text, refused: the repository itself holds a conflict on this document.
					set({ saveFailure: { path, error } });
					return false;
				}
				const overtaken = documentReads.get(path) !== mine;
				newestRead(path);
				const document: HomeDocument = {
					path,
					blob: theirs.blob,
					markdown: theirs.markdown,
					indexError: theirs.indexError,
				};
				// Typing went on while the other version was read. No draft means it was discarded: theirs stands.
				const latest = get().drafts[path]?.text;
				const { parts, joined } = joinDraft(base.markdown, latest, theirs.markdown);
				if (joined === null) {
					set({ clash: { path, parts, theirs: document } });
					return false;
				}
				set(state => ({
					documents: { ...state.documents, [path]: document },
					drafts:
						state.drafts[path]?.text !== latest
							? state.drafts
							: joined === theirs.markdown
								? without(state.drafts, path)
								: { ...state.drafts, [path]: { text: joined, base: document } },
				}));
				if (joined === theirs.markdown) {
					if (overtaken) void readDocument(path);
					return true;
				}
				text = joined;
				base = document;
			}
		}
	};

	const whileSaving = async <T>(path: string, submit: (at: number) => Promise<T>): Promise<T> => {
		const at = era;
		set(state => ({ saving: { ...state.saving, [path]: true } }));
		let done: T;
		try {
			done = await submit(at);
		} finally {
			if (at === era)
				set(state => {
					const draft = state.drafts[path];
					return {
						saving: without(state.saving, path),
						drafts: draft && draft.text === draft.base.markdown ? without(state.drafts, path) : state.drafts,
					};
				});
		}
		// Another repository since then has saves of its own.
		if (at !== era) return done;
		const { path: shown, editing, drafts, saveFailure, clash } = get();
		// Words typed during the save of a document that was left since have no other moment to be written.
		if (drafts[path] && !(editing && shown === path) && !saveFailure && !clash) void get().save(path);
		return done;
	};

	const write = (path: string, text: string, base: HomeDocument) =>
		whileSaving(path, at => {
			set({ saveFailure: null });
			return saveText(path, text, base, at);
		});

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
		pendingRepository: null,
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
		edit: (path, text) => {
			const state = get();
			const base = state.drafts[path]?.base ?? state.documents[path];
			if (!base) return;
			// During a save, going back to the base is an edit like any other.
			if (text === base.markdown && !state.saving[path]) {
				if (refusedSave?.path === path && !state.clash) return state.discard(path);
				return set({ drafts: without(state.drafts, path) });
			}
			set({ drafts: { ...state.drafts, [path]: { text, base } } });
		},
		discard: path => {
			const clearNotice = refusedSave?.path === path;
			if (clearNotice) refusedSave = null;
			set(state => ({
				...(clearNotice && { blocked: state.snapshot?.blocked ?? null }),
				drafts: without(state.drafts, path),
				clash: state.clash?.path === path ? null : state.clash,
				saveFailure: state.saveFailure?.path === path ? null : state.saveFailure,
			}));
		},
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
		resolveConflict: async (conflict, markdown) => {
			const { path, remoteHead } = conflict;
			const { snapshot, drafts, saving } = get();
			if (!snapshot || saving[path]) throw new Error("revision_conflict");
			const { binding } = snapshot;
			const submitted = drafts[path];
			return whileSaving(path, async at => {
				// Only a missing file may be resolved as a creation.
				const current = await readHome({ op: "document", path, binding }).catch((error: unknown) => {
					if (homeError(error) !== "invalid_path") throw error;
					return null;
				});
				// Never use a newer file's blob to authorize the choice made against an older version.
				const shown = conflict.workingTree ? conflict.remote : conflict.local;
				if (at !== era || (current?.markdown ?? null) !== shown) throw new Error("revision_conflict");
				const result = await saveFile(at, {
					opId: crypto.randomUUID(),
					path,
					binding,
					expectedBlob: current?.blob ?? null,
					markdown,
					remoteHead,
				});
				if (at !== era) return;
				newestRead(path);
				const saved = { path, blob: result.blob, markdown };
				set(state => {
					// Someone can return to the editor before the answer. Only the draft the choice
					// included is settled. Apply later typing over that choice, asking again if needed.
					const latest = state.drafts[path];
					const { parts, joined } = joinDraft(
						submitted?.text ?? latest?.base.markdown ?? markdown,
						latest === submitted ? undefined : latest?.text,
						markdown,
					);
					return {
						documents: { ...state.documents, [path]: saved },
						drafts:
							latest && joined !== markdown
								? { ...state.drafts, [path]: { text: joined ?? latest.text, base: saved } }
								: without(state.drafts, path),
						clash:
							joined === null ? { path, parts, theirs: saved } : state.clash?.path === path ? null : state.clash,
						saveFailure: state.saveFailure?.path === path ? null : state.saveFailure,
					};
				});
				adoptSave(path, result.snapshot);
			});
		},
		create: async (path, markdown) => {
			const at = era;
			const { blob, snapshot } = await saveFile(at, {
				opId: crypto.randomUUID(),
				binding: binding(),
				path,
				expectedBlob: null,
				markdown,
			});
			if (at !== era) return;
			newestRead(path);
			set(state => ({ documents: { ...state.documents, [path]: { path, blob, markdown } }, editing: true }));
			adopt(snapshot);
			get().open(path);
		},
		rename: async (path, to) => {
			const at = era;
			const document = get().drafts[path]?.base ?? get().documents[path];
			if (!document) throw new Error("revision_conflict");
			const markdown = get().drafts[path]?.text ?? document.markdown;
			const { blob, snapshot } = await saveFile(at, {
				opId: crypto.randomUUID(),
				binding: binding(),
				path: to,
				expectedBlob: document.blob,
				markdown,
				renameFrom: path,
			});
			if (at !== era) return;
			newestRead(path);
			newestRead(to);
			const moved = (list: string[]) => list.map(item => (item === path ? to : item));
			set(state => {
				const saved: HomeDocument = { path: to, blob, markdown };
				const text = state.drafts[path]?.text;
				const drafts = without(state.drafts, path);
				return {
					documents: { ...without(state.documents, path), [to]: saved },
					// Words typed during the rename go with the document.
					drafts: text === undefined || text === markdown ? drafts : { ...drafts, [to]: { text, base: saved } },
					path: state.path === path ? to : state.path,
					back: moved(state.back),
					forward: moved(state.forward),
				};
			});
			const { marks } = get();
			saveMarks({ favourites: moved(marks.favourites), recents: moved(marks.recents) });
			adoptSave(to, snapshot);
		},
		manage: async request => {
			const at = era;
			const opening = "repository" in request;
			const result = await mutation(
				// An opening refusal describes the candidate, never the current binding.
				opening ? null : at,
				window.omp.homeRepo.manage(opening ? request : { binding: binding(), ...request }),
			);
			if (at !== era) return;
			// A paired change may have overtaken this answer. Status names the current repository.
			if (opening || request.op === "disconnect") await readStatus();
			else adopt(result.snapshot);
			return result;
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
			refusedSave = null;
			documentReads.clear();
			parked.clear();
			set({
				...EMPTY,
				phase: "unknown",
				failure: null,
				snapshot: null,
				repository: null,
				pendingRepository: null,
				view: "document",
				inboxTab: "proposals",
				marks: { favourites: [], recents: [] },
				panes: storedPanes(),
			});
		},
	};
});
