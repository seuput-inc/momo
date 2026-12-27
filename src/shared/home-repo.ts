/** JSON contract shared by the desktop, paired pages and the native home service.
 * A target selects a repository. The caller's live connection supplies its authority.
 * An omitted target means this computer's current binding. */
export type HomeTarget = { ownerDevice?: string; binding?: string };
export type HomeGrant = { read: boolean; save: boolean; manage: boolean };
export type HomeSync = "clean" | "pending" | "offline" | "conflict" | "blocked";
export type HomeCurator = { mode: "rules" } | { mode: "ai"; model: string };
export type HomeErrorCode =
	| "not_connected"
	| "auth_required"
	| "forbidden"
	| "offline"
	| "index_rebuilding"
	| "revision_conflict"
	| "invalid_path"
	| "secret_detected"
	| "too_large"
	| "remote_rejected"
	| "disk_full"
	| "curator_busy";

export type HomeSnapshot = {
	binding: string;
	generation: number;
	head: string | null;
	sync: HomeSync;
	pendingProposals: number;
	/** Selected on the repository's computer. Only a status read includes it. */
	curator?: HomeCurator;
	indexReady: boolean;
	error?: HomeErrorCode;
};
/** A local binding change or a generation gap requires a fresh status read. */
export type HomeChanged = (HomeSnapshot | { bindingChanged: true }) & { ownerDevice?: string };
export type HomeRepository = { id: string; repository: string; branch: string; private: true };
export type HomeHit = {
	ref: string;
	path: string;
	heading?: string;
	title: string;
	excerpt: string;
	revision: string;
	reason: string[];
};
export type HomeNode = {
	path: string;
	title: string;
	blob: string;
	status: string;
	pinned: boolean;
	tags: string[];
	appliesTo: string[];
	confidence?: string;
	indexError?: "frontmatter";
};
export type HomeEdge = {
	source: string;
	target: string | null;
	rawTarget: string;
	heading?: string;
	targetHeading?: string;
	kind: "wiki" | "markdown" | "supersedes" | "superseded_by";
	excerpt?: string;
};
export type HomeHeading = { heading: string; level: number; startByte: number; endByte: number };
export type HomeConflict = {
	path: string;
	base: string | null;
	local: string | null;
	remote: string | null;
	remoteHead: string;
	/** For an interrupted save, remote is the competing working-tree text. */
	workingTree?: true;
};
export type HomeCommit = { oid: string; subject: string; timestamp: number };
export type HomeProposal = {
	kind: "lesson" | "decision" | "playbook" | "skill" | "reference" | "correction";
	title: string;
	problem: string;
	resolution: string;
	appliesTo: string[];
	evidence: string[];
	suggestedLinks: string[];
};
export type HomeReceipt = {
	proposal: HomeProposal;
	state:
		| "queued"
		| "claimed"
		| "validated"
		| "prepared"
		| "committing"
		| "pushing"
		| "unknown"
		| "published"
		| "rejected";
	created: number;
	commit: string | null;
	/** The engine that applied the proposal, including a fallback to local rules. */
	curator?: HomeCurator;
	reason?: string;
};

export type HomeRead = HomeTarget &
	(
		| { op: "status" }
		| { op: "repositories"; page?: number }
		| { op: "tree"; prefix?: string; limit?: number; offset?: number }
		| { op: "search"; query: string; limit?: number; project?: string; near?: string; automatic?: boolean }
		| { op: "document"; path: string }
		| { op: "section"; ref: string }
		| { op: "section"; path: string; heading: string }
		| { op: "outline" | "links"; path: string }
		| { op: "graph"; path?: string; hops?: 1 | 2; project?: string; tag?: string; status?: string; limit?: number }
		| { op: "history"; path?: string; limit?: number }
		| { op: "diff"; oid: string }
		| { op: "conflicts" }
		| { op: "inbox" | "learning"; limit?: number; offset?: number }
	);
export type HomeReadResult =
	| {
			op: "status";
			snapshot: HomeSnapshot | null;
			repository: HomeRepository | null;
			/** Waiting for this computer's GitHub sign-in. A previous binding can still be active. */
			pendingRepository?: string;
	  }
	| { op: "repositories"; repositories: HomeRepository[]; hasMore: boolean }
	| { op: "tree"; documents: HomeNode[]; truncated: boolean }
	| { op: "search"; hits: HomeHit[]; hasHits: boolean }
	| { op: "document"; path: string; blob: string; markdown: string; indexError?: "frontmatter" }
	| { op: "section"; path: string; blob: string; heading?: string; text: string }
	| { op: "outline"; outline: HomeHeading[] }
	| { op: "links"; links: HomeEdge[]; backlinks: HomeEdge[]; truncated: boolean }
	| { op: "graph"; nodes: HomeNode[]; edges: HomeEdge[]; truncated: boolean }
	| { op: "history"; commits: HomeCommit[] }
	| { op: "diff"; oid: string; diff: string }
	| { op: "conflicts"; conflicts: HomeConflict[] }
	| { op: "inbox" | "learning"; receipts: HomeReceipt[]; truncated: boolean };

export type HomeManage = HomeTarget &
	(
		| { op: "connect" | "create"; repository: string }
		| { op: "disconnect" | "sync" | "reindex" | "runCurator" }
		| { op: "grant"; peer: string; grant: HomeGrant }
		| { op: "revert"; oid: string; expectedHead: string }
	);
export type HomeManageResult = { snapshot: HomeSnapshot | null };
/** Null expectedBlob creates a file. For a rename expectedBlob belongs to
 * renameFrom, and path must be unused. Resolve only against the head shown. */
export type HomeSave = HomeTarget & {
	opId: string;
	path: string;
	expectedBlob: string | null;
	markdown: string;
	renameFrom?: string;
	remoteHead?: string;
};
export type HomeSaveResult = { snapshot: HomeSnapshot; blob: string };

export interface HomeRepoApi {
	read(request: HomeRead): Promise<HomeReadResult>;
	manage(request: HomeManage): Promise<HomeManageResult>;
	save(request: HomeSave): Promise<HomeSaveResult>;
	onChanged(listener: (event: HomeChanged) => void): () => void;
}
