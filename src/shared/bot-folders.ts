/** Desktop owner calls only. Paths and exclusions in a preview stay on the picking computer. */
export type FolderTarget =
	| { tabId: string; botId: string | null; device: string | null }
	| { roomId: string; device: string | null; messageId: string; text: string };

export interface PickedFolder {
	selectionId: string;
	name: string;
	path: string;
}

export interface FolderTotals {
	entries: number;
	bytes: number;
}

export interface FolderOmissions {
	secrets: number;
	regenerable: number;
	links: number;
}

/** Mirrors remote::attachments::Refusal. */
export type FolderError =
	| {
			reason:
				| "updateRequired"
				| "disconnected"
				| "accessDenied"
				| "invalidManifest"
				| "unsafePath"
				| "unsupportedName"
				| "nameCollision"
				| "link"
				| "fileInUse"
				| "sourceChanged"
				| "spaceUnknown"
				| "integrity"
				| "restartRequired"
				| "cancelled"
				| "io";
	  }
	| { reason: "limitExceeded"; totals: FolderTotals }
	| { reason: "insufficientSpace"; required: number; available: number }
	| { reason: "temporarySpaceUnknown"; required: number }
	| { reason: "nothingToSend"; omitted: FolderOmissions }
	| { reason: "outOfOrder"; expected: number };

export type FolderResult<T = unknown> = ({ ok: true } & T) | { ok: false; error: FolderError };

export interface FolderScan {
	selectionId: string;
	target: FolderTarget;
	/** Exact source names from earlier scans of this selection. */
	includeDirs: string[];
	/** Current draft paths (completed selection IDs for rooms), for counting previous folder copies in this send. */
	previousPaths?: string[];
}

export interface FolderPreview {
	id: string;
	kind: "local" | "remote";
	/** Before opting into secrets. A local reference transfers zero bytes. */
	totals: FolderTotals;
	excluded: { source: string; reason: "secret" | "regenerable" | "link" }[];
	problems: { source: string; reason: "unsupportedName" | "nameCollision" }[];
}

export interface FolderConfirmation {
	id: string;
	target: FolderTarget;
	/** Only the secret entries explicitly checked and confirmed for this preview. */
	secrets: string[];
}

export type FolderStatus =
	| { phase: "packing" | "reconnecting" }
	| { phase: "sending"; sent: number; total: number }
	| { phase: "unpacking"; written: number; total: number }
	| { phase: "complete"; kind: "local" | "remote"; path: string; selectionId?: never; omitted: FolderOmissions }
	| { phase: "complete"; kind: "local" | "remote"; selectionId: string; path?: never; omitted: FolderOmissions }
	| { phase: "failed"; error: FolderError };

export interface ReceivedFolder {
	key: string;
	/** First received folder name when available. Use key for cleanup. */
	label?: string;
	status: "incoming" | "extracting" | "complete" | "missing" | "cleanupPending" | "corrupt";
	directory: string | null;
	storedBytes: number;
	diskBytes: number;
	reservedBytes: number;
}

export interface BotFoldersApi {
	pick(dropped?: string): Promise<PickedFolder | null>;
	/** Retry and changes to includeDirs both require a fresh scan and confirmation. */
	scan(request: FolderScan): Promise<FolderResult<FolderPreview>>;
	start(request: FolderConfirmation): Promise<FolderResult>;
	status(id: string): Promise<FolderStatus>;
	/** The preview id stops one transfer. The selection id also releases the pick. */
	cancel(id: string): Promise<FolderResult>;
	list(): Promise<FolderResult<{ items: ReceivedFolder[] }>>;
	/** Retry a failed cleanup by choosing the same key again. */
	remove(key: string): Promise<FolderResult>;
}
