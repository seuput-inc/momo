/** JSON contract shared by the desktop, paired pages and the native home service.
 * A target selects a repository. The caller's live connection supplies its authority.
 * An omitted target means this computer's current binding. */
export type HomeTarget = { ownerDevice?: string; binding?: string };
export type HomeGrant = { read: boolean; save: boolean; manage: boolean };
export type HomeSync = "clean" | "pending" | "offline" | "conflict" | "blocked";
export type HomeCurator = { mode: "rules" } | { mode: "ai"; model: string };
export type HomeBlockReason =
	| "not_markdown"
	| "hidden"
	| "invalid_path"
	| "too_large"
	| "batch_too_large"
	| "private_path"
	| "personal"
	| "secret"
	| "symlink"
	| "hardlink"
	| "protected"
	| "owner_only"
	| "read_only"
	| "invalid_text"
	| "collision"
	| "unsupported";
/** The native firewall supplies up to five display-safe relative paths. Never include matched text. */
export type HomeBlocked = {
	files: { path: string; reason: HomeBlockReason }[];
	total: number;
	/** The count is a lower bound when the diagnostic scan exhausted its budget. */
	truncated?: boolean;
};
export type HomeDropReason =
	| "missing_session_generation"
	| "no_verified_check"
	| "unsupported_command"
	| "no_reusable_candidate"
	| "evidence_expired"
	| "firewall_blocked"
	| "waiting_for_quorum";
export type HomeQuorumStatus = {
	requiredVotes: number;
	/** Eligible replies when a majority could not even start a vote. */
	receivedVotes: number;
	reason: "offline" | "head_mismatch" | "membership_changed" | "vote_refused" | null;
};
/** Anonymous counters since this binding opened on its host. No session or voter identities. */
export type HomePipeline = {
	completedTurns: number;
	trackerPreserved: number;
	checksVerified: number;
	candidatesCreated: number;
	queued: number;
	published: number;
	rejected: number;
	droppedByReason: Partial<Record<HomeDropReason, number>>;
	/** Earliest scheduled queue run in Unix milliseconds, or null without pending work. */
	nextCuratorAt: number | null;
	/** Last observed quorum, or null before the first ballot. */
	quorumStatus: HomeQuorumStatus | null;
};
export type HomeAutomation = {
	/** Unix milliseconds of the last successful sync of this binding. */
	lastSyncAt: number | null;
	curatorDevice: "local" | { name: string } | null;
	/** References actually delivered over the last 24 hours. */
	jitHits: number;
	autoSkills: number;
	/** Absent on older hosts. */
	pipeline?: HomePipeline;
};
/** A local index and inbox snapshot. Samples contain display-safe paths only.
 * Broken links name their sources, never the unresolved text. */
export type HomeHealth = {
	op: "health";
	score: number;
	orphans: number;
	brokenLinks: number;
	staleDocs: number;
	duplicateCandidates: number;
	quarantined: number;
	pending: number;
	pipeline?: HomePipeline;
	samples: {
		orphans: string[];
		brokenLinks: string[];
		staleDocs: string[];
		duplicateCandidates: [string, string][];
	};
};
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
	automation?: HomeAutomation;
	indexReady: boolean;
	error?: HomeErrorCode;
	blocked?: HomeBlocked;
};
/** Broadcasts carry no file names. Read status for a block, binding change or generation gap. */
export type HomeChanged = (Omit<HomeSnapshot, "blocked" | "curator" | "automation"> | { bindingChanged: true }) & {
	ownerDevice?: string;
};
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
export type HomeCommit = {
	oid: string;
	subject: string;
	timestamp: number;
	/** Validated relative Markdown paths for the complete commit, even in a document's history. */
	documents?: string[];
	/** Descriptive Git metadata from the publishing device. Never proof of a local check. */
	knowledge?: { title: string; kind: HomeProposal["kind"]; sourceProject?: string }[];
};
/** A local record of a repair to existing documents, separate from proposals. */
export type HomeRefactor = { commit: string; curator: HomeCurator };
export type HomeProposal = {
	kind: "lesson" | "decision" | "playbook" | "skill" | "reference" | "correction";
	title: string;
	problem: string;
	resolution: string;
	appliesTo: string[];
	evidence: string[];
	suggestedLinks: string[];
};
/** Anonymous events on this computer for the last twelve hours. Pending is the current queue size.
 * A turn, a rejected claim, and a failed publication are separate events. Counts need not sum to turns. */
export type HomeLearningSummary = {
	since: number;
	notSubmitted: number;
	accessDenied: number;
	noEvidence: number;
	pending: number;
	duplicates: number;
	failed: number;
	published: number;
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
	/** Project scope without the project/ prefix. Absent on global or redacted proposals. */
	sourceProject?: string;
	/** Validated relative Markdown paths changed together in this commit. */
	documents?: string[];
	/** An observation reports a conclusion from a completed turn without an independent check. */
	evidenceKind?: "check" | "observation" | "skill" | "recovery";
	/** The engine that applied the proposal, including a fallback to local rules. */
	curator?: HomeCurator;
	/** Local-only marker for admitted sanitized proposals. */
	healed?: true;
	/** Independent verifications recorded by this host. */
	verifiedCount?: number;
	reason?: string;
};

export type HomeRead = HomeTarget &
	(
		| { op: "status" }
		| { op: "health" }
		| { op: "repositories"; page?: number }
		| { op: "tree"; prefix?: string; limit?: number; offset?: number }
		| { op: "search"; query: string; limit?: number; project?: string; near?: string; automatic?: boolean }
		| { op: "document"; path: string }
		| { op: "section"; ref: string }
		| { op: "section"; path: string; heading: string }
		| { op: "outline" | "links"; path: string }
		| { op: "graph"; path?: string; hops?: 1 | 2; project?: string; tag?: string; status?: string; limit?: number }
		| { op: "history"; path?: string; limit?: number; offset?: number }
		| { op: "diff"; oid: string }
		| { op: "conflicts" }
		| { op: "inbox" | "learning"; limit?: number; offset?: number }
	);
export type HomeReadResult =
	| HomeHealth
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
	| { op: "history"; commits: HomeCommit[]; truncated?: boolean; nextOffset?: number }
	| { op: "diff"; oid: string; diff: string }
	| { op: "conflicts"; conflicts: HomeConflict[] }
	| {
			op: "inbox" | "learning";
			receipts: HomeReceipt[];
			truncated: boolean;
			nextOffset?: number;
			refactors?: HomeRefactor[];
			/** Only returned by learning on hosts that record anonymous outcomes. */
			summary?: HomeLearningSummary;
	  };

/** The desktop chooses the binding. For organize, repository names the refused source. */
export type HomeOpening = { op: "connect" | "create" | "organize"; repository: string };
export type HomeManage = HomeTarget &
	(
		| HomeOpening
		| { op: "disconnect" | "sync" | "reindex" | "runCurator" | "runRefactor" }
		| { op: "grant"; peer: string; grant: HomeGrant }
		| { op: "revert"; oid: string; expectedHead: string }
	);
/** Mutations report file refusals as data so transports never have to parse diagnostic strings. */
export type HomeRefusal = { error: HomeErrorCode; blocked: HomeBlocked };
export type HomeManageSuccess = {
	snapshot: HomeSnapshot | null;
	/** Number of repairs applied by runRefactor, including zero for a no-op. */
	refactored?: number;
};
export type HomeManageResult = HomeManageSuccess | HomeRefusal;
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
export type HomeSaveResult = { snapshot: HomeSnapshot; blob: string } | HomeRefusal;

export interface HomeRepoApi {
	read(request: HomeRead): Promise<HomeReadResult>;
	manage(request: HomeManage): Promise<HomeManageResult>;
	save(request: HomeSave): Promise<HomeSaveResult>;
	onChanged(listener: (event: HomeChanged) => void): () => void;
}
