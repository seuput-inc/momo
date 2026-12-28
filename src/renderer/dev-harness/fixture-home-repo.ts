/**
 * The dev harness's home repo (`shared/home-repo.ts`), all of it invented: `?home=connected` opens a small knowledge
 * repository, `?home=organized` opens a paired copy, `?home=signin` asks for a GitHub sign-in first and
 * `?home=pending` awaits sign-in to a paired choice.
 * A save moves only the generation, as the service's does: the head follows a moment later with the push, and never
 * with `?homeOffline=1`. `?homeDocs=<n>` adds that many documents, for the graph and the list at scale.
 * `?homeBlocked=1` refuses a connection or sync at the firewall. `?homePipeline=dropped` has an empty inbox and the
 * reasons nothing reached it, `?homePipeline=waiting` holds proposals a missing vote keeps back. `?homeSummary=1` adds
 * the counts of the last twelve hours and an observation, as a newer host sends them. Without them the host is
 * one that sends no counters yet. `?homeQuiet=1` has nothing to settle: no proposals and no gaps.
 * `?homeHistory=<n>` adds that many older commits that name their own documents and lessons, as a newer host sends them.
 * Saves, renames, undo and the curator change
 * the state here and are announced as the native service announces them.
 */
import { EMPTY_GITHUB_AUTH_STATE, type GithubAuthState } from "../../shared/github-auth";
import type {
	HomeBlocked,
	HomeCommit,
	HomeConflict,
	HomeCurator,
	HomeEdge,
	HomeErrorCode,
	HomeLearningSummary,
	HomeManage,
	HomeManageResult,
	HomeNode,
	HomePipeline,
	HomeRead,
	HomeReadResult,
	HomeReceipt,
	HomeRefactor,
	HomeRepository,
	HomeSave,
	HomeSaveResult,
	HomeSnapshot,
} from "../../shared/home-repo";
import { IPC_COMMANDS, IPC_EVENTS } from "../../shared/ipc-types";
import { readFrontmatter } from "../components/home-repo/frontmatter";
import { knowledgeGaps } from "../components/home-repo/graph-model";
import { draftOutline } from "../components/home-repo/outline";
import { insideCode, linkIndex, resolveLink, wikiMatches } from "../components/home-repo/wiki-links";
import { webRuntime } from "../web/runtime";

const query = new URLSearchParams(location.search);
const MODE = query.get("home");
const EXTRA = Number(query.get("homeDocs") ?? 0);
const OFFLINE = query.get("homeOffline") === "1";
const BLOCKED: HomeBlocked | undefined =
	query.get("homeBlocked") === "1"
		? {
				total: 7,
				files: [
					{ path: ".cache/index.md", reason: "hidden" },
					{ path: "assets/logo.png", reason: "not_markdown" },
					{ path: "notes/dump.md", reason: "too_large" },
					{ path: "notes/login.md", reason: "secret" },
					{ path: "team/setup.md", reason: "private_path" },
				],
			}
		: undefined;
const PIPELINE = query.get("homePipeline");
const QUIET = query.get("homeQuiet") === "1";
const HISTORY = Number(query.get("homeHistory") ?? 0);
const PUSH_MS = 300;
const NOW = Date.now();
const HOUR = 3_600_000;
const GLOSSARY = "references/glossary.md";

const page = (fields: Record<string, string>, body: string) =>
	`---\n${Object.entries(fields)
		.map(([key, value]) => `${key}: ${value}`)
		.join("\n")}\n---\n${body}`;

const PIPELINES: Record<string, HomePipeline> = {
	dropped: {
		completedTurns: 48,
		trackerPreserved: 41,
		checksVerified: 9,
		candidatesCreated: 3,
		queued: 1,
		published: 1,
		rejected: 2,
		droppedByReason: {
			no_verified_check: 32,
			unsupported_command: 7,
			no_reusable_candidate: 6,
			evidence_expired: 1,
			firewall_blocked: 1,
			waiting_for_quorum: 2,
		},
		nextCuratorAt: null,
		quorumStatus: { requiredVotes: 2, receivedVotes: 2, reason: null },
	},
	waiting: {
		completedTurns: 6,
		trackerPreserved: 6,
		checksVerified: 2,
		candidatesCreated: 2,
		queued: 2,
		published: 0,
		rejected: 0,
		droppedByReason: { waiting_for_quorum: 3 },
		nextCuratorAt: NOW + 12 * 60_000,
		quorumStatus: { requiredVotes: 2, receivedVotes: 1, reason: "offline" },
	},
};

const SUMMARY: Omit<HomeLearningSummary, "pending"> | undefined =
	query.get("homeSummary") === "1"
		? {
				since: NOW - 12 * HOUR,
				notSubmitted: 21,
				accessDenied: 1,
				noEvidence: 32,
				duplicates: 4,
				failed: 2,
				published: 3,
			}
		: undefined;

const DOCUMENTS: Record<string, string> = {
	"AGENTS.md": "# 에이전트 안내\n\n작업을 시작하기 전에 [[index]]와 관련 [[프로젝트 지도]]를 읽는다.\n",
	"index.md":
		"# 지식 목차\n\n- [[프로젝트 지도]]\n- [[배포 플레이북]]\n- [[검색 순위 결정]]\n- [[한글 입력 교훈]]\n- [[오프라인 동기화]]\n",
	"projects/project-map.md": page(
		{ title: "프로젝트 지도", tags: "[지도, 구조]", applies_to: "[project/atlas, project/orbit]", status: "active" },
		"# 프로젝트 지도\n\n두 프로젝트는 [[오프라인 동기화|동기화 계층]]을 함께 쓴다.\n\n## Atlas\n\n[[검색 순위 결정]]을 따르고 배포는 [[배포 플레이북#되돌리기]]를 본다.\n\n## Orbit\n\n- 색인은 [[색인 재구축]]에서 다시 만든다.\n- 남은 일은 [[용량 계획]]에 정리한다.\n",
	),
	"decisions/search-ranking.md": page(
		{
			title: "검색 순위 결정",
			status: "active",
			tags: "[검색, 결정]",
			applies_to: "[project/atlas]",
			confidence: "high",
			updated: "2026-12-20",
			aliases: "[검색 순위 규칙]",
			supersedes: "[../archive/search-by-date.md]",
		},
		"# 검색 순위 결정\n\n제목과 별칭 일치를 본문 일치보다 먼저 보여 준다. 근거는 [[검색 품질 측정]]에 있고, 한글은 [[한글 입력 교훈#조합 중 확정 금지|조합 중 확정 금지]] 규칙을 따른다.\n\n## 순서\n\n1. 정확한 이름과 별칭\n2. 제목의 앞부분\n3. 본문과 태그\n\n> [!NOTE]\n> 최신 순 정렬은 폐기했다. 이전 결정은 [날짜순 검색](../archive/search-by-date.md)에 남아 있다.\n\n## 구현\n\n```ts\n// [[코드 안의 괄호]]는 링크가 아니다\nconst rank = (hit: Hit) => hit.title * 4 + hit.body;\n```\n\n인라인 코드 `[[예시]]`도 그대로 둔다. 다음 단계는 [[용량 계획]]이다.\n\n## 확인\n\n| 질문 | 첫 결과 |\n| --- | --- |\n| 배포 되돌리기 | 배포 플레이북 |\n| 조합 입력 | 한글 입력 교훈 |\n",
	),
	"decisions/offline-sync.md": page(
		{
			title: "오프라인 동기화",
			status: "active",
			tags: "[동기화, 결정]",
			applies_to: "[project/atlas, project/orbit]",
		},
		"# 오프라인 동기화\n\n저장은 로컬 커밋이 먼저다. 충돌은 [[충돌 해결 순서]]로 푼다.\n\n## 재시도\n\n연결이 돌아오면 [[배포 플레이북]]의 점검표를 다시 돌린다.\n",
	),
	"lessons/hangul-input.md": page(
		{ title: "한글 입력 교훈", status: "active", tags: "[한글, 입력]", pinned: "true" },
		"# 한글 입력 교훈\n\n## 조합 중 확정 금지\n\n조합 중 Enter는 입력기의 것이다. [[검색 순위 결정]]의 자동완성에도 적용한다.\n",
	),
	"lessons/search-quality.md": page(
		{
			title: "검색 품질 측정",
			status: "active",
			tags: "[검색, 측정]",
			applies_to: "[project/atlas]",
			updated: "2026-12-18",
		},
		"# 검색 품질 측정\n\n질문 40개로 [[검색 순위 결정]]의 전후를 비교했다.\n",
	),
	"playbooks/release.md": page(
		{ title: "배포 플레이북", status: "active", tags: "[배포]", applies_to: "[project/atlas, project/orbit]" },
		"# 배포 플레이북\n\n## 점검표\n\n- [x] 테스트\n- [ ] 서명\n\n## 되돌리기\n\n직전 버전을 다시 배포하고 [[오프라인 동기화]] 상태를 확인한다.\n",
	),
	"playbooks/reindex.md": page(
		{ title: "색인 재구축", status: "draft", tags: "[검색, 운영]", applies_to: "[project/orbit]" },
		"# 색인 재구축\n\n[[오프라인 동기화]]가 끝난 뒤에 실행한다.\n\n```sh\n# 검색 순위 결정\n```\n\n다시 만든 뒤에는 `검색 순위 결정`의 예시로 첫 결과를 확인하고, 검색 순위 결정을 바꾼 날에도 한 번 더 돌린다.\n",
	),
	"references/conflict-order.md": page(
		{ title: "충돌 해결 순서", status: "active", tags: "[동기화]" },
		"# 충돌 해결 순서\n\n원격, 로컬, 이전 판을 나란히 비교한다. [[오프라인 동기화]] 참고.\n\n목록의 순서는 검색 순위 규칙과 같다.\n",
	),
	[GLOSSARY]: page(
		{ title: "용어집", status: "active", tags: "[참고]", updated: "2024-02-01" },
		"# 용어집\n\n병합 용어는 충돌 해결 순서를 참고한다.\n",
	),
	"references/broken.md": "---\ntitle: [닫히지 않은 목록\n---\n# 형식 오류\n\nYAML을 고쳐야 한다.\n",
	"archive/search-by-date.md": page(
		{ title: "날짜순 검색", status: "superseded", tags: "[검색]", superseded_by: "../decisions/search-ranking.md" },
		"# 날짜순 검색\n\n최신 문서를 먼저 보여 준다.\n",
	),
};

/** One added document in three is of a type of its own. */
const FOLDERS = ["decisions", "lessons", "playbooks", "skills", "references"];
const PROJECTS = ["atlas", "orbit", "harbor", "lumen", "quartz", "delta", "meadow", "signal"];
for (let at = 0; at < EXTRA; at++)
	DOCUMENTS[
		`${at % 3 ? "notes" : FOLDERS[at % FOLDERS.length]}/${String(Math.floor(at / 100)).padStart(3, "0")}/note-${at}.md`
	] = page(
		{ applies_to: `[project/${PROJECTS[at % PROJECTS.length]}]` },
		// Most links stay in the project, one document in seven reaches another.
		`# 기록 ${at}\n\n[[note-${(at % PROJECTS.length) + PROJECTS.length * Math.floor(at / PROJECTS.length / 3)}]]${at % 7 === 0 ? ` [[note-${(at * 7 + 1) % EXTRA}]]` : ""}\n`,
	);

if (QUIET) {
	delete DOCUMENTS[GLOSSARY];
	delete DOCUMENTS["references/broken.md"];
	for (const [path, text] of Object.entries(DOCUMENTS))
		DOCUMENTS[path] = text.replaceAll("[[용량 계획]]", "용량 계획");
}

/** The subjects the native service gives its commits (`home_repo/sync.rs`). */
const SUBJECTS = {
	first: "Initialize knowledge repository",
	learned: "Integrate verified knowledge",
	repaired: "Organize existing knowledge",
	reverted: "Revert knowledge change",
	saved: "Update knowledge documents",
};

/** Commits older than the three written out below: subject, document, hours ago and what was learned, if known here. */
const EARLIER: [string, string, number, [string, HomeReceipt["proposal"]["kind"], string, string]?][] = [
	[
		SUBJECTS.learned,
		"decisions/offline-sync.md",
		101,
		["저장은 로컬 커밋이 먼저", "decision", "연결이 끊기면 저장이 사라짐", "로컬 커밋 뒤에 올리기"],
	],
	[SUBJECTS.reverted, "playbooks/reindex.md", 120],
	[
		SUBJECTS.learned,
		"playbooks/reindex.md",
		122,
		["색인은 동기화가 끝난 뒤 재구축", "playbook", "재구축 중 새 문서가 빠짐", "동기화 완료 뒤 실행"],
	],
	[
		SUBJECTS.learned,
		"playbooks/release.md",
		149,
		["배포 전 서명 점검", "playbook", "서명 누락으로 설치 실패", "점검표에 서명 확인 추가"],
	],
	[SUBJECTS.saved, "projects/project-map.md", 170],
	[
		SUBJECTS.learned,
		"lessons/search-quality.md",
		196,
		["질문 40개로 순위 비교", "lesson", "체감으로만 순위를 판단함", "고정 질문의 첫 결과를 비교"],
	],
	[SUBJECTS.repaired, "references/conflict-order.md", 220],
	[
		SUBJECTS.learned,
		"references/conflict-order.md",
		244,
		["세 판을 나란히 비교", "reference", "충돌에서 이전 판을 놓침", "원격·로컬·이전 판을 함께 표시"],
	],
	[SUBJECTS.saved, "AGENTS.md", 290],
	[
		SUBJECTS.learned,
		"decisions/search-ranking.md",
		320,
		["제목 일치를 본문보다 먼저", "decision", "본문 일치가 위에 나옴", "제목과 별칭에 가중치"],
	],
	[SUBJECTS.first, "index.md", 400],
];

const proposal = (
	title: string,
	kind: HomeReceipt["proposal"]["kind"],
	problem: string,
	resolution: string,
	age: number,
) =>
	({
		proposal: {
			kind,
			title,
			problem,
			resolution,
			appliesTo: ["project/atlas"],
			evidence: ["test: 42 passed"],
			suggestedLinks: [],
		},
		state: "queued",
		created: NOW - age,
		commit: null,
	}) satisfies HomeReceipt;

function hash(text: string): string {
	let [a, b] = [0x811c9dc5, 0x1000193];
	for (let at = 0; at < text.length; at++) {
		a = Math.imul(a ^ text.charCodeAt(at), 16777619);
		b = Math.imul(b ^ text.charCodeAt(at), 2246822519);
	}
	const part = (value: number) => (value >>> 0).toString(16).padStart(8, "0");
	return `${part(a)}${part(b)}${part(a ^ b)}${part(a + b)}${part(b - a)}`;
}

function node(path: string, markdown: string): HomeNode {
	const { fields, invalid, bodyStart } = readFrontmatter(markdown);
	const all = (key: string) => fields.find(field => field.key === key)?.values ?? [];
	const heading = /^# (.+)$/m.exec(markdown.slice(bodyStart))?.[1];
	return {
		path,
		title: all("title")[0] ?? heading ?? path.replace(/^.*\/|\.md$/g, ""),
		blob: hash(markdown),
		status: all("status")[0] ?? (path.startsWith("archive/") ? "archived" : "active"),
		pinned: all("pinned")[0] === "true",
		tags: all("tags"),
		appliesTo: all("applies_to"),
		confidence: all("confidence")[0],
		...(invalid ? { indexError: "frontmatter" as const } : {}),
	};
}

function edgesOf(path: string, markdown: string, index: ReadonlyMap<string, string | null>): HomeEdge[] {
	const { fields, bodyStart } = readFrontmatter(markdown);
	const outline = draftOutline(markdown);
	const edge = (raw: string, kind: HomeEdge["kind"], at: number): HomeEdge => {
		const { path: target, heading } = resolveLink(path, raw, kind === "wiki", index);
		const section = outline.findLast(item => item.offset <= at)?.heading;
		const line = markdown.slice(markdown.lastIndexOf("\n", at) + 1, markdown.indexOf("\n", at));
		return {
			source: path,
			target,
			rawTarget: raw,
			kind,
			...(section ? { heading: section } : {}),
			...(heading ? { targetHeading: heading } : {}),
			excerpt: line.replace(/^[#>\s-]+/, ""),
		};
	};
	const body = (at: number) => at >= bodyStart && !insideCode(markdown, at);
	return [
		...wikiMatches(markdown).flatMap(({ raw, start }) => (body(start) ? [edge(raw, "wiki", start)] : [])),
		...[...markdown.matchAll(/\]\(([^)\s]+\.md[^)\s]*)\)/g)].map(match =>
			edge(match[1] ?? "", "markdown", match.index),
		),
		...fields.flatMap(({ key, values }) =>
			key === "supersedes" || key === "superseded_by" ? values.map(value => edge(value, key, 0)) : [],
		),
	];
}

const fail = (code: HomeErrorCode): never => {
	throw new Error(code);
};

export function createHomeRepoFixture(emit: (channel: string, payload: unknown) => void, curator: () => HomeCurator) {
	const documents = new Map(Object.entries(DOCUMENTS));
	let connected = MODE === "connected" || MODE === "organized";
	let signedIn = MODE !== "signin" && MODE !== "pending";
	let generation = 1;
	let syncBlocked = false;
	let refuseSync = BLOCKED;
	const repository: HomeRepository = {
		id: MODE === "organized" ? "home-4" : "home-1",
		repository: MODE === "organized" ? "example/notes-home" : "example/home",
		branch: "main",
		private: true,
	};
	let pendingRepository = MODE === "pending" ? repository.repository : undefined;
	const commits: (HomeCommit & { diff: string; undo?: [string, string | null][] })[] = [
		{
			oid: hash("commit-3"),
			subject: SUBJECTS.learned,
			timestamp: NOW - HOUR,
			diff: "diff --git a/lessons/hangul-input.md b/lessons/hangul-input.md\nindex 1..2 100644\n--- a/lessons/hangul-input.md\n+++ b/lessons/hangul-input.md\n@@ -7,3 +7,5 @@\n # 한글 입력 교훈\n \n-입력 중 Enter를 확인한다.\n+## 조합 중 확정 금지\n+\n+조합 중 Enter는 입력기의 것이다. [[검색 순위 결정]]의 자동완성에도 적용한다.\n",
		},
		{
			oid: hash("commit-2"),
			subject: SUBJECTS.saved,
			timestamp: NOW - 26 * HOUR,
			diff: "diff --git a/decisions/search-ranking.md b/decisions/search-ranking.md\nindex 1..2 100644\n--- a/decisions/search-ranking.md\n+++ b/decisions/search-ranking.md\n@@ -12,3 +12,4 @@\n 1. 정확한 이름과 별칭\n 2. 제목의 앞부분\n-3. 본문\n+3. 본문과 태그\n",
		},
		{
			oid: hash("commit-1"),
			subject: SUBJECTS.learned,
			timestamp: NOW - 80 * HOUR,
			diff: "diff --git a/archive/search-by-date.md b/archive/search-by-date.md\nindex 1..2 100644\n--- a/archive/search-by-date.md\n+++ b/archive/search-by-date.md\n@@ -1,3 +1,3 @@\n title: 날짜순 검색\n-status: active\n+status: superseded\n",
		},
	];
	commits.push(
		...EARLIER.map(([subject, path, hours]) => ({
			oid: hash(`${path}${hours}`),
			subject,
			timestamp: NOW - hours * HOUR,
			diff: `diff --git a/${path} b/${path}\nindex 1..2 100644\n--- a/${path}\n+++ b/${path}\n@@ -1,1 +1,2 @@\n # ${path}\n+${subject}\n`,
		})),
	);
	for (let at = 1; at <= HISTORY; at++) {
		const title = `지난 교훈 ${at}`;
		commits.push({
			oid: hash(title),
			subject: title,
			timestamp: NOW - (400 + at * 5) * HOUR,
			diff: "",
			documents: ["lessons/search-quality.md"],
			knowledge: [{ title, kind: "lesson", sourceProject: "atlas" }],
		});
	}
	let inbox: HomeReceipt[] = [
		proposal(
			"색인은 동기화 뒤에 만든다",
			"lesson",
			"동기화 중 색인이 두 번 만들어짐",
			"완료 이벤트 뒤 한 번만 실행",
			2 * HOUR,
		),
		proposal(
			"서명 실패 시 되돌리기 순서",
			"playbook",
			"서명 단계에서 배포가 멈춤",
			"직전 버전 배포 후 인증서 확인",
			5 * HOUR,
		),
	];
	let pipeline = PIPELINE === null ? undefined : PIPELINES[PIPELINE];
	if (PIPELINE === "dropped" || QUIET) inbox = [];
	const refactors: HomeRefactor[] = [];
	const learning: HomeReceipt[] = [
		{
			...proposal("조합 중 Enter 처리", "lesson", "조합 중 추천이 확정됨", "입력기 이벤트면 무시", 3 * HOUR),
			state: "published",
			commit: commits[0]?.oid ?? null,
			curator: { mode: "rules" },
			...(SUMMARY && { evidenceKind: "observation" }),
		},
		{
			...proposal("모든 저장을 즉시 올리기", "decision", "저장이 늦게 보임", "저장마다 푸시", 30 * HOUR),
			state: "rejected",
			reason: "오프라인 동기화 결정과 어긋남",
		},
		...(SUMMARY
			? [
					{
						...proposal("재연결 커서 저장", "decision", "이벤트가 두 번 전달됨", "전달 전에 커서 저장", 6 * HOUR),
						state: "rejected",
						reason: "evidence_expired",
						evidenceKind: "observation",
					} satisfies HomeReceipt,
				]
			: []),
		...EARLIER.flatMap(([, path, hours, learned]): HomeReceipt[] =>
			learned
				? [
						{
							...proposal(...learned, hours * HOUR),
							state: "published",
							commit: hash(`${path}${hours}`),
							curator: { mode: "rules" },
						},
					]
				: [],
		),
	];
	if (QUIET) learning.splice(1, 1);
	let conflicts: HomeConflict[] =
		query.get("homeConflict") === "1"
			? [
					{
						path: "decisions/offline-sync.md",
						base: "# 오프라인 동기화\n\n저장은 로컬이 먼저다.\n\n## 재시도\n\n1분마다 다시 시도한다.\n",
						local: "# 오프라인 동기화\n\n저장은 로컬 커밋이 먼저다.\n\n## 재시도\n\n연결이 돌아오면 다시 시도한다.\n",
						remote: "# 오프라인 동기화\n\n저장은 로컬이 먼저다.\n\n## 재시도\n\n5분마다 다시 시도한다.\n",
						remoteHead: hash("remote"),
					},
				]
			: [];
	for (const { path, local } of conflicts) {
		if (local === null) documents.delete(path);
		else documents.set(path, local);
	}

	/** The newest commit GitHub has; the ones over it wait for a push. */
	let head = commits[0]?.oid ?? "";
	let pushing: ReturnType<typeof setTimeout> | undefined;
	const published = () => commits.slice(commits.findIndex(({ oid }) => oid === head));

	let cache: { nodes: HomeNode[]; edges: HomeEdge[] } | null = null;
	const graph = () => {
		if (!cache) {
			const nodes = [...documents]
				.map(([path, markdown]) => node(path, markdown))
				.sort((a, b) => (a.path < b.path ? -1 : 1));
			const index = linkIndex(nodes);
			cache = { nodes, edges: [...documents].flatMap(([path, markdown]) => edgesOf(path, markdown, index)) };
		}
		return cache;
	};
	const snapshot = (): HomeSnapshot => ({
		binding: repository.id,
		generation,
		head,
		sync: conflicts.length > 0 ? "conflict" : head === commits[0]?.oid ? "clean" : OFFLINE ? "offline" : "pending",
		pendingProposals: inbox.length,
		indexReady: true,
		...(syncBlocked && { sync: "blocked", error: "invalid_path" }),
	});
	const changed = (): HomeSnapshot => {
		generation++;
		cache = null;
		const now = snapshot();
		queueMicrotask(() => emit(IPC_EVENTS.HOME_REPO_CHANGED, now));
		return now;
	};
	/** Everything committed so far is on GitHub. */
	const push = (): HomeSnapshot => {
		head = commits[0]?.oid ?? head;
		return changed();
	};
	const commit = (subject: string, edits: [string, string | null][]) => {
		const undo = edits.map(([path]): [string, string | null] => [path, documents.get(path) ?? null]);
		const lines = (text: string | null, sign: string) =>
			text === null
				? []
				: text
						.replace(/\n$/, "")
						.split("\n")
						.map(line => `${sign}${line}`);
		const diff = edits
			.map(([path, after]) => {
				const before = documents.get(path) ?? null;
				const [old, fresh] = [lines(before, "-"), lines(after, "+")];
				return [
					`diff --git a/${path} b/${path}`,
					before === null ? "--- /dev/null" : `--- a/${path}`,
					after === null ? "+++ /dev/null" : `+++ b/${path}`,
					`@@ -${old.length ? 1 : 0},${old.length} +${fresh.length ? 1 : 0},${fresh.length} @@`,
					...old,
					...fresh,
					"",
				].join("\n");
			})
			.join("");
		for (const [path, text] of edits) {
			if (text === null) documents.delete(path);
			else documents.set(path, text);
		}
		const oid = hash(`${subject}${generation}${diff}`);
		commits.unshift({ oid, subject, timestamp: Date.now(), diff, undo });
		return oid;
	};
	const textOf = (path: string): string => documents.get(path) ?? fail("invalid_path");

	const read = (request: HomeRead): HomeReadResult => {
		if (request.op === "status")
			return {
				op: "status",
				snapshot: connected
					? {
							...snapshot(),
							curator: curator(),
							...(syncBlocked && { blocked: BLOCKED }),
							automation: {
								lastSyncAt: NOW - 120_000,
								curatorDevice: BLOCKED ? { name: "Mac Studio" } : "local",
								jitHits: 12,
								autoSkills: 3,
								...(pipeline && { pipeline }),
							},
						}
					: null,
				repository: connected ? repository : null,
				pendingRepository,
			};
		if (request.op === "repositories") {
			if (!signedIn) fail("auth_required");
			return {
				op: "repositories",
				repositories: ["example/home", "example/notes", "studio/handbook"].map((name, at) => ({
					id: `home-${at + 1}`,
					repository: name,
					branch: "main",
					private: true,
				})),
				hasMore: false,
			};
		}
		if (!connected) fail("not_connected");
		const { nodes, edges } = graph();
		const slice = <T>(items: T[], limit = 100, offset = 0) => ({
			items: items.slice(offset, offset + limit),
			truncated: items.length > offset + limit,
		});
		switch (request.op) {
			case "health": {
				const active = nodes.filter(
					node =>
						node.status === "active" &&
						!node.indexError &&
						!["index.md", "AGENTS.md", "README.md"].includes(node.path),
				);
				const orphans = knowledgeGaps(active, edges).orphans.map(node => node.path);
				const broken = edges.filter(edge => edge.kind === "wiki" && edge.target === null);
				const stale = documents.get(GLOSSARY)?.includes("updated: 2024-02-01") ? [GLOSSARY] : [];
				const findings = orphans.length + broken.length + stale.length + inbox.length;
				return {
					op: "health",
					score: findings ? Math.floor((100 * active.length) / (active.length + findings)) : 100,
					orphans: orphans.length,
					brokenLinks: broken.length,
					staleDocs: stale.length,
					duplicateCandidates: 0,
					quarantined: 0,
					pending: inbox.length,
					samples: {
						orphans: orphans.slice(0, 5),
						brokenLinks: broken.slice(0, 5).map(edge => edge.source),
						staleDocs: stale,
						duplicateCandidates: [],
					},
				};
			}
			case "tree": {
				const { items, truncated } = slice(nodes, request.limit ?? 500, request.offset);
				return { op: "tree", documents: items, truncated };
			}
			case "search": {
				const words = request.query.toLowerCase().split(/\s+/).filter(Boolean);
				const hits = nodes
					.filter(({ path, title }) =>
						words.every(word => `${title}\n${documents.get(path)}`.toLowerCase().includes(word)),
					)
					.slice(0, request.limit ?? 5)
					.map(({ path, title, blob }) => {
						const text = textOf(path);
						const at = Math.max(0, text.toLowerCase().indexOf(words[0] ?? ""));
						return {
							ref: `${path}@${blob}`,
							path,
							title,
							excerpt: text.slice(Math.max(0, at - 20), at + 60).replace(/\s+/g, " "),
							revision: commits[0]?.oid ?? "",
							reason: ["body"],
						};
					});
				return { op: "search", hits, hasHits: hits.length > 0 };
			}
			case "document": {
				const markdown = textOf(request.path);
				const { blob, indexError } = node(request.path, markdown);
				return { op: "document", path: request.path, blob, markdown, indexError };
			}
			case "section": {
				const path = "path" in request ? request.path : (request.ref.split("@")[0] ?? "");
				const text = textOf(path);
				const outline = draftOutline(text);
				const at = "heading" in request ? outline.findIndex(item => item.heading === request.heading) : 0;
				const start = outline[at] ?? fail("invalid_path");
				const end = outline.slice(at + 1).find(item => item.level <= start.level)?.offset;
				return {
					op: "section",
					path,
					blob: hash(text),
					heading: start.heading,
					text: text.slice(start.offset, end),
				};
			}
			case "outline": {
				const text = textOf(request.path);
				const bytes = (at: number) => new TextEncoder().encode(text.slice(0, at)).length;
				const outline = draftOutline(text);
				return {
					op: "outline",
					outline: outline.map(({ heading, level, offset }, at) => ({
						heading,
						level,
						startByte: bytes(offset),
						endByte: bytes(outline[at + 1]?.offset ?? text.length),
					})),
				};
			}
			case "links":
				textOf(request.path);
				return {
					op: "links",
					links: edges.filter(edge => edge.source === request.path),
					backlinks: edges.filter(edge => edge.target === request.path),
					truncated: false,
				};
			case "graph": {
				let near: Set<string> | null = null;
				if (request.path) {
					near = new Set([request.path]);
					for (let hop = 0; hop < (request.hops ?? 1); hop++) {
						const before = new Set(near);
						for (const { source, target } of edges) {
							if (target && before.has(source)) near.add(target);
							if (target && before.has(target)) near.add(source);
						}
					}
				}
				const kept = nodes.filter(
					item =>
						(!near || near.has(item.path)) &&
						(!request.status || item.status === request.status) &&
						(!request.tag || item.tags.includes(request.tag)) &&
						(!request.project ||
							item.appliesTo.some(scope => scope.replace(/^project\//, "") === request.project)),
				);
				const { items, truncated } = slice(kept, request.limit ?? 1000);
				const shown = new Set(items.map(item => item.path));
				return {
					op: "graph",
					nodes: items,
					edges: edges.filter(({ source, target }) => shown.has(source) && (target === null || shown.has(target))),
					truncated,
				};
			}
			case "history": {
				const { path } = request;
				const own = path ? published().filter(({ diff }) => diff.includes(` b/${path}\n`)) : published();
				const { items, truncated } = slice(own, Math.min(request.limit ?? 50, 100), request.offset);
				return {
					op: "history",
					commits: items.map(({ diff: _, undo: __, ...commit }) => commit),
					...(truncated && { nextOffset: (request.offset ?? 0) + items.length }),
				};
			}
			case "diff":
				return {
					op: "diff",
					oid: request.oid,
					diff: commits.find(({ oid }) => oid === request.oid)?.diff ?? fail("invalid_path"),
				};
			case "conflicts":
				return { op: "conflicts", conflicts };
			case "inbox":
			case "learning": {
				const { items, truncated } = slice(
					request.op === "inbox" ? inbox : learning,
					request.limit,
					request.offset,
				);
				return {
					op: request.op,
					receipts: items,
					truncated,
					...(request.op === "learning" && {
						refactors: refactors.slice(0, 100),
						...(SUMMARY && { summary: { ...SUMMARY, pending: inbox.length } }),
					}),
				};
			}
		}
	};

	const manage = async (request: HomeManage): Promise<HomeManageResult> => {
		if ("repository" in request) {
			if (webRuntime()) fail("forbidden");
			if (!signedIn) fail("auth_required");
			// The service refuses a public repository; this one stands for them.
			if (request.repository.endsWith("/public")) fail("forbidden");
			if (BLOCKED && request.op === "connect") return { error: "invalid_path", blocked: BLOCKED };
			if (request.op === "create" && request.repository === "taken") fail("remote_rejected");
			connected = true;
			const copy = request.op === "organize";
			const name = request.repository.includes("/") ? request.repository : `example/${request.repository}`;
			repository.id = copy ? "home-4" : "home-1";
			repository.repository = copy ? `${name}-home` : name;
			syncBlocked = false;
			refuseSync = copy ? undefined : BLOCKED;
			return { snapshot: changed() };
		}
		if (!connected) fail("not_connected");
		if (refuseSync && request.op === "sync") {
			syncBlocked = true;
			changed();
			return { error: "invalid_path", blocked: refuseSync };
		}
		if (request.op === "disconnect") {
			connected = false;
			emit(IPC_EVENTS.HOME_REPO_CHANGED, { bindingChanged: true });
			return { snapshot: null };
		}
		if (request.op === "runCurator") {
			const engine = curator();
			await new Promise(resolve => setTimeout(resolve, 400));
			// One pass is one commit, whatever number of proposals it took in.
			const oid =
				inbox.length > 0 &&
				commit(
					SUBJECTS.learned,
					inbox.map(({ proposal: { title, problem, resolution } }) => [
						`lessons/${title}.md`,
						`# ${title}\n\n${problem}. ${resolution}.\n\n관련: [[오프라인 동기화]]\n`,
					]),
				);
			if (oid)
				learning.unshift(
					...inbox.map(
						(receipt): HomeReceipt => ({ ...receipt, state: "published", commit: oid, curator: engine }),
					),
				);
			if (pipeline)
				pipeline = {
					...pipeline,
					published: pipeline.published + inbox.length,
					nextCuratorAt: null,
					quorumStatus: { requiredVotes: 2, receivedVotes: 2, reason: null },
				};
			inbox = [];
			return { snapshot: push() };
		}
		if (request.op === "runRefactor") {
			if (OFFLINE) fail("offline");
			if (conflicts.length > 0) fail("revision_conflict");
			if (syncBlocked && BLOCKED) return { error: "invalid_path", blocked: BLOCKED };
			const text = documents.get(GLOSSARY);
			if (!text || text !== DOCUMENTS[GLOSSARY] || !documents.has("references/conflict-order.md"))
				return { snapshot: snapshot(), refactored: 0 };
			const oid = commit(SUBJECTS.repaired, [
				[GLOSSARY, `${text}\n## Related\n\n- [[references/conflict-order.md]]\n`],
			]);
			refactors.unshift({ commit: oid, curator: { mode: "rules" } });
			return { snapshot: push(), refactored: 1 };
		}
		if (request.op === "revert") {
			if (request.expectedHead !== head) fail("revision_conflict");
			const target = commits.find(({ oid }) => oid === request.oid) ?? fail("invalid_path");
			commit(SUBJECTS.reverted, target.undo ?? []);
			return { snapshot: push() };
		}
		return { snapshot: changed() };
	};

	const save = (request: HomeSave): HomeSaveResult => {
		if (!connected) fail("not_connected");
		const { path, markdown, renameFrom } = request;
		// Assembled here so the source holds no credential-shaped text.
		if (markdown.includes(["AKIA", "EXAMPLE"].join(""))) {
			if (!Object.hasOwn(DOCUMENTS, path)) fail("secret_detected");
			return { error: "secret_detected", blocked: { total: 1, files: [{ path, reason: "secret" }] } };
		}
		const before = documents.get(renameFrom ?? path);
		if ((before === undefined ? null : hash(before)) !== request.expectedBlob) fail("revision_conflict");
		if (renameFrom && documents.has(path)) fail("revision_conflict");
		const conflict = conflicts.find(item => item.path === path);
		if (conflict && request.remoteHead !== conflict.remoteHead) fail("revision_conflict");
		conflicts = conflicts.filter(item => item !== conflict);
		commit(SUBJECTS.saved, [...(renameFrom ? [[renameFrom, null] as [string, null]] : []), [path, markdown]]);
		if (!OFFLINE) {
			clearTimeout(pushing);
			pushing = setTimeout(push, PUSH_MS);
		}
		return { snapshot: changed(), blob: hash(markdown) };
	};

	return {
		/** `{ value }` for a channel of this fixture, else null. */
		answer(channel: string, args: unknown[]): { value: unknown } | null {
			switch (channel) {
				case IPC_COMMANDS.HOME_REPO_READ:
					return { value: read(args[0] as HomeRead) };
				case IPC_COMMANDS.HOME_REPO_MANAGE:
					return { value: manage(args[0] as HomeManage) };
				case IPC_COMMANDS.HOME_REPO_SAVE:
					return { value: save(args[0] as HomeSave) };
				case IPC_COMMANDS.GITHUB_AUTH_REFRESH:
				case IPC_COMMANDS.GITHUB_AUTH_LOGIN_START: {
					if (MODE !== "signin" && MODE !== "pending") return null;
					if (channel === IPC_COMMANDS.GITHUB_AUTH_LOGIN_START) {
						signedIn = true;
						if (pendingRepository) {
							pendingRepository = undefined;
							connected = true;
							emit(IPC_EVENTS.HOME_REPO_CHANGED, { bindingChanged: true });
						}
					}
					return {
						value: {
							...EMPTY_GITHUB_AUTH_STATE,
							status: {
								installed: true,
								version: "2.62.0",
								authenticated: signedIn,
								login: signedIn ? "example" : null,
								otherAccounts: [],
							},
						} satisfies GithubAuthState,
					};
				}
				default:
					return null;
			}
		},
		/** Another device's save: the text changes under the page. */
		remoteEdit(path: string, markdown: string) {
			commit(SUBJECTS.saved, [[path, markdown]]);
			push();
		},
	};
}
