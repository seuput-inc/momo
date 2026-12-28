/**
 * The home repo: a private GitHub repository of Markdown knowledge (rules: .momo/rules/home-repo.md). Unconnected it
 * is two buttons. Connected it is three panes (files, document, document info), and the graph, the inbox and the history
 * take the document's place; a phone shows one area and puts the side panes in sheets. All of it is loaded on demand.
 */
import { FolderGit2, Info, PanelLeft, PanelRight, RefreshCw } from "lucide-react";
import { type RefObject, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { useShellMode } from "../../hooks/use-shell-mode";
import { lazyChunk } from "../../lib/chunk-load";
import { copyText, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { openExternal } from "../../lib/open-external";
import { useHomeWords } from "../../locales/home-repo";
import { type HomeView, useHomeRepoStore } from "../../stores/home-repo";
import { toast } from "../../stores/toast";
import { webRuntime } from "../../web/runtime";
import {
	Button,
	ConfirmDialog,
	IconButton,
	InlineNotice,
	Input,
	MenuButton,
	Modal,
	PageLayout,
	SegmentedChoice,
	Sheet,
} from "../common";
import "../../styles/home-repo.css";
import { DocumentAside } from "./DocumentAside";
import { DocumentPane, type ShowHeading } from "./DocumentPane";
import { DocumentTree } from "./DocumentTree";
import { errorText, mayConnect, mayManage, maySave, reportFailure, useHomeAction } from "./home-actions";
import { homeMcpSnippet } from "./home-mcp-snippet";
import { newDocumentPath } from "./home-tree";
import { draftOutline, savedOutline } from "./outline";
import { PaneDivider } from "./PaneDivider";
import { Rows } from "./Rows";
import { useDocumentKeys } from "./use-document-keys";
import { useHomeRead, useHomeRevision } from "./use-home-read";
import { useHomeWork } from "./use-home-work";
import { linkIndex } from "./wiki-links";

const HomeOnboarding = lazyChunk(() => import("./HomeOnboarding").then(m => ({ default: m.HomeOnboarding })));
const PendingHome = lazyChunk(() => import("./HomeOnboarding").then(m => ({ default: m.PendingHome })));
const GraphView = lazyChunk(() => import("./GraphView").then(m => ({ default: m.GraphView })));
const InboxView = lazyChunk(() => import("./InboxView").then(m => ({ default: m.InboxView })));
const HistoryView = lazyChunk(() => import("./HistoryView").then(m => ({ default: m.HistoryView })));

const Loading = () => (
	<div className="min-w-0 flex-1 p-4">
		<Rows count={8} />
	</div>
);

export function HomeRepoPage() {
	const words = useHomeWords();
	const phase = useHomeRepoStore(state => state.phase);
	const binding = useHomeRepoStore(state => state.snapshot?.binding);
	const failure = useHomeRepoStore(state => state.failure);
	useDocumentKeys();
	useEffect(() => {
		const { refresh, saveAll } = useHomeRepoStore.getState();
		void refresh();
		// Typed text is written when the page or the window goes out of view.
		const hidden = () => document.visibilityState === "hidden" && saveAll();
		document.addEventListener("visibilitychange", hidden);
		// The host's model selection can change without a repository edit.
		const reread = () => void refresh();
		const resynced = webRuntime()?.onResynced(reread);
		const rolesChanged = window.omp.orchestration?.onChanged?.(reread);
		const accountsChanged = window.omp.accounts?.onChanged?.(reread);
		return () => {
			document.removeEventListener("visibilitychange", hidden);
			resynced?.();
			rolesChanged?.();
			accountsChanged?.();
			saveAll();
		};
	}, []);
	if (phase === "connected") return <HomeWorkspace key={binding} />;
	return (
		<PageLayout body="fill" title={words.title}>
			{phase === "unknown" && <Loading />}
			{phase === "failed" && (
				<div className="p-4">
					<InlineNotice
						action={
							<Button onClick={() => void useHomeRepoStore.getState().refresh()} size="sm">
								{words.retry}
							</Button>
						}
						live
						title={errorText(words, failure, words.readFailed)}
						tone="danger"
					/>
				</div>
			)}
			{phase === "disconnected" && (
				<Suspense fallback={<Loading />}>
					<HomeOnboarding />
				</Suspense>
			)}
		</PageLayout>
	);
}

type Naming = { kind: "new"; name: string } | { kind: "rename"; path: string };

function HomeWorkspace() {
	const t = useT();
	const words = useHomeWords();
	const phone = useShellMode() === "phone";
	const store = useHomeRepoStore.getState;
	const repository = useHomeRepoStore(state => state.repository);
	const pending = useHomeRepoStore(state => state.pendingRepository);
	const view = useHomeRepoStore(state => state.view);
	const path = useHomeRepoStore(state => state.path);
	const document = useHomeRepoStore(state => (state.path ? (state.documents[state.path] ?? null) : null));
	const draft = useHomeRepoStore(state => (state.path ? state.drafts[state.path] : undefined));
	const nodes = useHomeRepoStore(state => state.nodes);
	const panes = useHomeRepoStore(state => state.panes);
	const [filter, setFilter] = useState("");
	const [sheet, setSheet] = useState<"tree" | "aside" | null>(null);
	const [scope, setScope] = useState<"all" | "local">("all");
	const [naming, setNaming] = useState<Naming | null>(null);
	const [leaving, setLeaving] = useState(false);
	const { busy, run } = useHomeAction(words);
	const work = useHomeWork();

	const index = useMemo(() => linkIndex(nodes), [nodes]);
	const revision = useHomeRevision();
	// The saved text's version: links and headings are the index's reading of exactly that text.
	const version = `${revision}:${document?.blob}`;
	const links = useHomeRead(path && document ? { op: "links" as const, path } : null, version);
	const headings = useHomeRead(path && document ? { op: "outline" as const, path } : null, version);
	const outline = useMemo(() => {
		if (draft) return draftOutline(draft.text);
		if (!document) return [];
		return headings.data ? savedOutline(document.markdown, headings.data.outline) : draftOutline(document.markdown);
	}, [draft, document, headings.data]);
	const showHeading = useRef<ShowHeading>(() => {});

	const tree = (onPicked?: () => void) => (
		<DocumentTree
			filter={filter}
			onFilter={setFilter}
			onNew={() => setNaming({ kind: "new", name: "" })}
			onPicked={onPicked}
			work={phone ? undefined : work.count}
		/>
	);
	const missing = (name: string) => setNaming({ kind: "new", name });
	const showGraph = () => {
		store().saveAll();
		setScope("local");
		store().show("graph");
	};
	const aside = (onPicked?: () => void) => (
		<DocumentAside
			index={index}
			links={links}
			onGraph={showGraph}
			onHeading={item => showHeading.current(item)}
			onMissing={maySave() ? missing : undefined}
			onPicked={onPicked}
			outline={outline}
		/>
	);
	const treeOpen = !phone && panes.leftOpen;
	const asideOpen = !phone && panes.rightOpen && view === "document";
	const toggleTree = (
		<IconButton
			data-home-toggle="tree"
			icon={<PanelLeft />}
			label={treeOpen ? words.hideTree : words.showTree}
			onClick={() => (phone ? setSheet("tree") : store().setPanes({ leftOpen: !panes.leftOpen }))}
			size="sm"
		/>
	);
	const views: { value: HomeView; label: string }[] = [
		{ value: "document", label: words.document },
		{ value: "graph", label: words.graph },
		{
			value: "inbox",
			label: work.count > 0 ? `${words.inbox} ${work.count.toLocaleString(uiLocale())}` : words.inbox,
		},
		{ value: "history", label: words.changes },
	];

	return (
		<PageLayout
			actions={
				<>
					{!treeOpen && (
						<SegmentedChoice<HomeView>
							aria-label={words.views}
							fit={phone ? "auto" : "content"}
							onChange={next => {
								if (next !== "document") store().saveAll();
								store().show(next);
							}}
							optionAttr="data-home-view"
							options={views}
							value={view}
						/>
					)}
					{maySave() && !phone && (
						<IconButton
							data-home-sync
							disabled={!mayManage()}
							icon={<RefreshCw />}
							label={words.sync}
							loading={busy === "sync"}
							onClick={() => void run({ op: "sync" })}
							size="sm"
						/>
					)}
					<MenuButton
						align="end"
						icon={<FolderGit2 />}
						items={[
							...(repository
								? [
										{
											id: "github",
											label: words.openGithub,
											onSelect: () => openExternal(`https://github.com/${repository.repository}`),
										},
									]
								: []),
							// A phone's header has room for the views and one button.
							...(phone && mayManage()
								? [
										{
											id: "sync",
											label: words.sync,
											disabled: busy === "sync",
											onSelect: () => void run({ op: "sync" }),
										},
									]
								: []),
							{
								id: "copy-mcp",
								label: words.copyExternalMcp,
								onSelect: async () => {
									const copied = await copyText(homeMcpSnippet());
									toast({
										variant: copied ? "success" : "error",
										message: copied ? t("common.copied") : t("common.copyFailed"),
									});
								},
							},
							...(mayManage()
								? [{ id: "reindex", label: words.reindex, onSelect: () => void run({ op: "reindex" }) }]
								: []),
							...(mayConnect()
								? [
										{
											id: "disconnect",
											label: words.disconnect,
											danger: true,
											separatorBefore: true,
											onSelect: () => setLeaving(true),
										},
									]
								: []),
						]}
						label={repository?.repository ?? words.title}
						size="sm"
						variant="ghost"
					/>
				</>
			}
			body="fill"
			meta={phone ? undefined : repository?.repository}
			title={phone ? words.shortTitle : words.title}
		>
			{pending && mayConnect() && (
				<Suspense fallback={null}>
					<PendingHome repository={pending} />
				</Suspense>
			)}
			<div className="flex min-h-0 flex-1 border-t border-(--sc-line)" data-home-workspace={view}>
				{treeOpen && (
					<>
						<aside
							aria-label={words.files}
							className="flex min-h-0 shrink-0 flex-col"
							style={{ width: panes.left }}
						>
							{tree()}
						</aside>
						<PaneDivider
							label={words.resizeTree}
							onWidth={left => store().setPanes({ left })}
							side="left"
							width={panes.left}
						/>
					</>
				)}
				{view === "document" ? (
					<DocumentPane
						document={document}
						edges={links.data?.links ?? []}
						index={index}
						leading={toggleTree}
						onGraph={showGraph}
						onMissing={missing}
						onRename={target => setNaming({ kind: "rename", path: target })}
						onTag={tag => {
							setFilter(`#${tag}`);
							if (phone) setSheet("tree");
							else store().setPanes({ leftOpen: true });
						}}
						outline={outline}
						phone={phone}
						showHeading={showHeading as RefObject<ShowHeading>}
						trailing={
							<IconButton
								data-home-toggle="aside"
								icon={phone ? <Info /> : <PanelRight />}
								label={asideOpen ? words.hideAside : words.showAside}
								onClick={() => (phone ? setSheet("aside") : store().setPanes({ rightOpen: !panes.rightOpen }))}
								size="sm"
							/>
						}
					/>
				) : (
					<div className="flex min-h-0 min-w-0 flex-1 flex-col">
						<Suspense fallback={<Loading />}>
							{view === "graph" ? (
								<GraphView leading={toggleTree} onMissing={missing} onScope={setScope} scope={scope} />
							) : view === "history" ? (
								<HistoryView leading={toggleTree} />
							) : (
								<InboxView leading={toggleTree} onMissing={missing} work={work} />
							)}
						</Suspense>
					</div>
				)}
				{asideOpen && (
					<>
						<PaneDivider
							label={words.resizeAside}
							onWidth={right => store().setPanes({ right })}
							side="right"
							width={panes.right}
						/>
						<aside
							aria-label={words.showAside}
							className="flex min-h-0 shrink-0 flex-col"
							style={{ width: panes.right }}
						>
							{aside()}
						</aside>
					</>
				)}
			</div>
			{phone && (
				<Sheet
					bodyClassName="flex min-h-0 flex-1 flex-col p-0"
					onClose={() => setSheet(null)}
					open={sheet !== null}
					placement={sheet === "aside" ? "right" : "left"}
					title={sheet === "aside" ? words.showAside : words.files}
				>
					{sheet === "aside" ? aside(() => setSheet(null)) : tree(() => setSheet(null))}
				</Sheet>
			)}
			{naming && <NameDialog naming={naming} onClose={() => setNaming(null)} />}
			<ConfirmDialog
				busy={busy === "disconnect"}
				confirmLabel={words.disconnect}
				consequence={words.disconnectBody}
				onCancel={() => setLeaving(false)}
				onConfirm={() => void run({ op: "disconnect" }).then(() => setLeaving(false))}
				open={leaving}
				title={words.disconnectTitle}
			/>
		</PageLayout>
	);
}

/** Names a new document, or gives one another name or folder. */
function NameDialog({ naming, onClose }: { naming: Naming; onClose: () => void }) {
	const words = useHomeWords();
	const nodes = useHomeRepoStore(state => state.nodes);
	const [name, setName] = useState(naming.kind === "new" ? naming.name : naming.path.replace(/\.md$/i, ""));
	const [busy, setBusy] = useState(false);
	const path = newDocumentPath("", name, nodes);
	const unchanged = naming.kind === "rename" && `${name.trim()}.md` === naming.path;
	const submit = async () => {
		if (!path || busy || unchanged) return;
		setBusy(true);
		const store = useHomeRepoStore.getState();
		try {
			if (naming.kind === "new") await store.create(path, `# ${path.slice(path.lastIndexOf("/") + 1, -3)}\n\n`);
			else {
				if (!store.documents[naming.path]) store.open(naming.path);
				await store.rename(naming.path, path);
			}
			onClose();
		} catch (error) {
			reportFailure(words, words.failed, error);
			setBusy(false);
		}
	};
	const title = naming.kind === "new" ? words.newDocument : words.rename;
	return (
		<Modal
			footer={
				<>
					<Button onClick={onClose} variant="ghost">
						{words.cancel}
					</Button>
					<Button disabled={!path || unchanged} loading={busy} onClick={() => void submit()} variant="primary">
						{naming.kind === "new" ? words.createAction : words.save}
					</Button>
				</>
			}
			onClose={onClose}
			open
			size="sm"
			title={title}
		>
			<Input
				aria-label={words.newName}
				mono
				onChange={event => setName(event.target.value)}
				onKeyDown={event => {
					if (event.key === "Enter" && !isImeKeyEvent(event)) void submit();
				}}
				placeholder={words.newName}
				value={name}
			/>
		</Modal>
	);
}
