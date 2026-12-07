/**
 * Pull request actions in the PR Center: create, merge, auto-merge, edit, close/reopen, merged worktree cleanup, and
 * handing fixes to a PR checkout session (`handToPrCheckout`).
 */
import { GitMerge, GitPullRequestClosed, Pencil, RotateCcw, Sparkles, Trash2, Zap, ZapOff } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type {
	RpcCommand,
	RpcGitBranch,
	RpcOrphanWorktree,
	RpcOrphanWorktrees,
	RpcPrCreateResult,
	RpcPrDetail,
	RpcPrDraftResult,
	RpcPrMergeMethod,
} from "../../../../shared/rpc-types";
import { useGitStatus } from "../../../hooks/use-git-status";
import { handToTab } from "../../../lib/composer-handoff";
import { github } from "../../../lib/github";
import { uploadGithubImage } from "../../../lib/github-image";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { useTabRpc } from "../../../lib/tab-rpc";
import { usePrCenterStore } from "../../../stores/pr-center";
import { useSessionStore } from "../../../stores/session";
import { useTabsStore } from "../../../stores/tabs";
import { toast } from "../../../stores/toast";
import { Badge, Banner, Button, ConfirmDialog, Input, MarkdownComposer, Select } from "../../common";
import { ActionButton, CheckLabel, FormModal, rpcOk, tOptions, useAction } from "../shared";
import { useAssignable } from "./PrPeople";

const MERGE_METHODS: RpcPrMergeMethod[] = ["merge", "squash", "rebase"];
const EMPTY_PR_FORM = { title: "", body: "", draft: true, picked: null as string | null };
const reloadPr = () => usePrCenterStore.getState().reloadSelected();

/** Open the PR's checkout session and put the prompt in its composer, unsent; nothing when the checkout failed (toasted). */
export async function handToPrCheckout(number: number, prompt: (cwd: string) => string): Promise<void> {
	const tabId = await usePrCenterStore.getState().checkout(number);
	if (!tabId) return;
	const cwd = useTabsStore.getState().tabs.find(tab => tab.id === tabId)?.cwd ?? "";
	handToTab(tabId, { text: prompt(cwd), mode: "prepend" });
}

function mergeBlock(detail: RpcPrDetail): "draft" | "conflicts" | "blocked" | null {
	if (detail.isDraft) return "draft";
	if (detail.mergeStateStatus === "DIRTY") return "conflicts";
	if (detail.mergeStateStatus === "BLOCKED") return "blocked";
	return null;
}

/** Whether auto-merge can help: an open, non-draft PR without conflicts that reviews or checks still hold back. */
export function autoMergeOffered(detail: RpcPrDetail): boolean {
	if (detail.state && detail.state !== "OPEN") return false;
	if (detail.autoMerge) return true;
	if (detail.isDraft || detail.mergeStateStatus === "DIRTY" || detail.mergeStateStatus === "UNSTABLE") return false;
	return (
		detail.reviewDecision === "REVIEW_REQUIRED" ||
		detail.reviewDecision === "CHANGES_REQUESTED" ||
		detail.mergeStateStatus === "BLOCKED" ||
		detail.mergeStateStatus === "BEHIND"
	);
}

export function PrAutoMergeButton({ detail, method }: { detail: RpcPrDetail; method: RpcPrMergeMethod }) {
	const t = useT();
	const { busy, run } = useAction<"auto">();
	if (!autoMergeOffered(detail)) return null;
	const on = Boolean(detail.autoMerge);
	return (
		<Button
			icon={on ? <ZapOff /> : <Zap />}
			loading={busy === "auto"}
			onClick={() =>
				void run(
					"auto",
					() => github({ op: "pr_auto_merge", number: detail.number, enable: !on, ...(on ? {} : { method }) }),
					{
						errorTitle: t(on ? "prCenter.autoMerge.disableFailed" : "prCenter.autoMerge.enableFailed"),
						success: t(on ? "prCenter.autoMerge.disabled" : "prCenter.autoMerge.enabled"),
						onFinally: reloadPr,
					},
				)
			}
			variant="secondary"
		>
			{t(on ? "prCenter.autoMerge.disable" : "prCenter.autoMerge.enable")}
		</Button>
	);
}

export function PrAutoMergeBadge({ detail }: { detail: RpcPrDetail }) {
	const t = useT();
	if (!detail.autoMerge || (detail.state && detail.state !== "OPEN")) return null;
	return (
		<Badge title={t("prCenter.autoMerge.by", { login: detail.autoMerge.by })} variant="accent">
			{t("prCenter.autoMerge.on", { method: t(`prCenter.merge.method.${detail.autoMerge.method}`) })}
		</Badge>
	);
}

export function PrStateButton({ detail }: { detail: RpcPrDetail }) {
	const t = useT();
	const [confirming, setConfirming] = useState(false);
	const { busy, run } = useAction<"state">();
	if (detail.state === "MERGED") return null;
	const closed = detail.state === "CLOSED";
	const change = () =>
		void run("state", () => github({ op: "pr_state", number: detail.number, state: closed ? "open" : "closed" }), {
			errorTitle: t(closed ? "prCenter.state.reopenFailed" : "prCenter.state.closeFailed"),
			success: t(closed ? "prCenter.state.reopened" : "prCenter.state.closedDone"),
			onSuccess: () => setConfirming(false),
			onFinally: reloadPr,
		});
	return (
		<>
			<ActionButton
				icon={closed ? <RotateCcw /> : <GitPullRequestClosed />}
				loading={busy === "state" && closed}
				onClick={() => (closed ? change() : setConfirming(true))}
				variant={closed ? "secondary" : "danger-soft"}
			>
				{t(closed ? "prCenter.state.reopen" : "prCenter.state.close")}
			</ActionButton>
			<ConfirmDialog
				busy={busy === "state"}
				confirmLabel={t("prCenter.state.close")}
				consequence={t("prCenter.state.closeBody", { number: String(detail.number) })}
				onCancel={() => setConfirming(false)}
				onConfirm={change}
				open={confirming}
				title={t("prCenter.state.closeTitle", { number: String(detail.number) })}
			/>
		</>
	);
}

export function PrMergedWorktree({ detail }: { detail: RpcPrDetail }) {
	const t = useT();
	const rpc = useTabRpc();
	const [worktree, setWorktree] = useState<RpcOrphanWorktree | null>(null);
	const [confirming, setConfirming] = useState(false);
	const { busy, run } = useAction<"remove">();
	const merged = detail.state === "MERGED";
	useEffect(() => {
		setWorktree(null);
		if (!merged) return;
		let live = true;
		rpc.command({ type: "get_orphan_worktrees" }, 180_000).then(
			res => {
				if (!live || !res.success) return;
				const found = (res.data as RpcOrphanWorktrees).worktrees.find(
					e => e.branch === detail.headRefName && (e.state === "landed" || e.state === "untouched"),
				);
				setWorktree(found ?? null);
			},
			() => undefined,
		);
		return () => {
			live = false;
		};
	}, [rpc, merged, detail.headRefName]);
	if (!worktree) return null;
	return (
		<>
			<Banner
				actions={
					<ActionButton icon={<Trash2 />} onClick={() => setConfirming(true)}>
						{t("prCenter.worktree.remove")}
					</ActionButton>
				}
				compact
				data-pr-merged-worktree
				variant="neutral"
			>
				{t("prCenter.worktree.unused", { branch: detail.headRefName })}
			</Banner>
			<ConfirmDialog
				busy={busy === "remove"}
				confirmLabel={t("prCenter.worktree.remove")}
				consequence={t("prCenter.worktree.removeBody", { path: worktree.path })}
				onCancel={() => setConfirming(false)}
				onConfirm={() =>
					void run(
						"remove",
						async () =>
							rpcOk(await rpc.command({ type: "remove_orphan_worktree", path: worktree.path }, 360_000)),
						{
							errorTitle: t("prCenter.worktree.removeFailed"),
							success: t("prCenter.worktree.removed", { branch: detail.headRefName }),
							onSuccess: () => {
								setWorktree(null);
								setConfirming(false);
							},
						},
					)
				}
				open={confirming}
				title={t("prCenter.worktree.removeTitle", { branch: detail.headRefName })}
			/>
		</>
	);
}

export function PrMergeButton({ detail }: { detail: RpcPrDetail }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const [method, setMethod] = useState<RpcPrMergeMethod>("merge");
	const [deleteBranch, setDeleteBranch] = useState(true);
	const { busy, run } = useAction<"merge">();
	if (detail.state && detail.state !== "OPEN") return null;
	const block = mergeBlock(detail);
	return (
		<>
			<ActionButton
				disabled={block === "draft"}
				icon={<GitMerge />}
				onClick={() => setOpen(true)}
				title={block ? t(`prCenter.merge.block.${block}`) : undefined}
			>
				{t("prCenter.merge.open")}
			</ActionButton>
			<FormModal
				busy={busy === "merge"}
				cancelAutoFocus
				onClose={() => setOpen(false)}
				onConfirm={() =>
					void run(
						"merge",
						async () =>
							rpcOk(
								await window.omp.rpc.command({ type: "pr_merge", number: detail.number, method, deleteBranch }),
							),
						{
							errorTitle: t("prCenter.merge.failed"),
							success: t("prCenter.merge.done", { number: String(detail.number) }),
							onSuccess: async () => {
								setOpen(false);
								await reloadPr();
							},
						},
					)
				}
				open={open}
				size="sm"
				submitLabel={t(`prCenter.merge.submit.${method}`)}
				title={t("prCenter.merge.title", { number: String(detail.number) })}
			>
				<div className="flex flex-col gap-3">
					<p className="text-sc-sm text-(--sc-text-secondary)">
						{t("prCenter.merge.body", { head: detail.headRefName, base: detail.baseRefName })}
					</p>
					<Select
						label={t("prCenter.merge.method")}
						onChange={e => setMethod(e.target.value as RpcPrMergeMethod)}
						options={tOptions(t, "prCenter.merge.method", MERGE_METHODS)}
						value={method}
					/>
					<CheckLabel
						checked={deleteBranch}
						label={t("prCenter.merge.deleteBranch", { head: detail.headRefName })}
						onChange={setDeleteBranch}
					/>
					{block && block !== "draft" && (
						<p className="text-sc-sm text-(--sc-warning)">{t(`prCenter.merge.block.${block}`)}</p>
					)}
					<div className="flex flex-wrap items-center gap-2">
						<PrAutoMergeButton detail={detail} method={method} />
					</div>
				</div>
			</FormModal>
		</>
	);
}

export function PrEditButton({ detail }: { detail: RpcPrDetail }) {
	const mentions = useAssignable();
	const t = useT();
	const [open, setOpen] = useState(false);
	const [form, setForm] = useState({ title: detail.title, body: detail.body, base: detail.baseRefName });
	const { busy, run } = useAction<"edit">();
	if (detail.state && detail.state !== "OPEN") return null;
	const set = (k: keyof typeof form, v: string) => setForm(cur => ({ ...cur, [k]: v }));
	return (
		<>
			<ActionButton
				icon={<Pencil />}
				onClick={() => {
					setForm({ title: detail.title, body: detail.body, base: detail.baseRefName });
					setOpen(true);
				}}
			>
				{t("prCenter.edit.open")}
			</ActionButton>
			<FormModal
				busy={busy === "edit"}
				onClose={() => setOpen(false)}
				onSubmit={() => {
					if (!form.title.trim()) return;
					const command: RpcCommand = {
						type: "pr_edit",
						number: detail.number,
						title: form.title !== detail.title ? form.title : undefined,
						body: form.body !== detail.body ? form.body : undefined,
						base: form.base.trim() && form.base.trim() !== detail.baseRefName ? form.base.trim() : undefined,
					};
					void run("edit", async () => rpcOk(await window.omp.rpc.command(command)), {
						errorTitle: t("prCenter.edit.failed"),
						onSuccess: async () => {
							setOpen(false);
							await reloadPr();
						},
					});
				}}
				open={open}
				size="lg"
				submitDisabled={!form.title.trim()}
				submitLabel={t("common.save")}
				title={t("prCenter.edit.title", { number: String(detail.number) })}
			>
				<Input
					label={t("prCenter.titleLabel")}
					onChange={e => set("title", e.target.value)}
					onInput={e => set("title", e.currentTarget.value)}
					value={form.title}
				/>
				<Input
					label={t("prCenter.edit.base")}
					mono
					onChange={e => set("base", e.target.value)}
					onInput={e => set("base", e.currentTarget.value)}
					value={form.base}
				/>
				<MarkdownComposer
					label={t("prCenter.bodyLabel")}
					mentions={mentions}
					onChange={v => set("body", v)}
					onImage={file => uploadGithubImage(file)}
					rows={10}
					value={form.body}
				/>
			</FormModal>
		</>
	);
}

/** Branch names a pull request can target: local ones and remote-tracking ones without their remote, once each. */
export function baseChoices(branches: readonly RpcGitBranch[], head: string | undefined, base: string | undefined) {
	const names = new Set<string>(base ? [base] : []);
	for (const branch of branches) {
		const name = branch.remote ? branch.name.replace(/^[^/]+\//, "") : branch.name;
		if (name && name !== "HEAD" && name !== head) names.add(name);
	}
	return [...names];
}

export function PrCreateDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const repo = usePrCenterStore(state => state.repo);
	const { status: git } = useGitStatus();
	const mentions = useAssignable({});
	const [form, setForm] = useState(EMPTY_PR_FORM);
	const [branches, setBranches] = useState<RpcGitBranch[]>([]);
	const { busy, run } = useAction<"draft" | "create">();
	const set = <K extends keyof typeof form>(k: K, v: (typeof form)[K]) => setForm(cur => ({ ...cur, [k]: v }));

	useEffect(() => {
		if (!open) return;
		setForm(EMPTY_PR_FORM);
		let active = true;
		// Orca `pull-request-template.ts:54-61`: the template fills an empty body; one the person started stays.
		github({ op: "pr_template" }).then(
			res => active && res.body && setForm(cur => (cur.body ? cur : { ...cur, body: res.body ?? "" })),
			() => undefined,
		);
		tabRpc.command({ type: "git_branches" }).then(
			res => active && res.success && setBranches(res.data as RpcGitBranch[]),
			() => undefined,
		);
		return () => {
			active = false;
		};
	}, [open, tabRpc]);

	const head = git?.branch ?? undefined;
	const defaultBase = repo?.available ? (repo.defaultBranch ?? undefined) : undefined;
	const base = form.picked ?? defaultBase;
	const choices = useMemo(() => baseChoices(branches, head, defaultBase), [branches, head, defaultBase]);
	const notConnected = !sidecarReady ? t("common.notConnected") : undefined;

	return (
		<FormModal
			busy={busy === "create"}
			cancelVariant="ghost"
			disabledReason={notConnected}
			formClassName="flex flex-col gap-4"
			onClose={onClose}
			onSubmit={() => {
				if (!sidecarReady || !form.title.trim() || busy === "create") return;
				void run(
					"create",
					async () => {
						const res = rpcOk<RpcPrCreateResult | undefined>(
							await tabRpc.prCreate({
								title: form.title.trim(),
								body: form.body,
								base,
								head,
								draft: form.draft,
							}),
						);
						if (res) {
							toast({ variant: "success", message: t("prCenter.created", { number: String(res.number) }) });
							openExternal(res.url);
						}
						void usePrCenterStore.getState().refresh();
						onClose();
					},
					{ errorTitle: t("prCenter.createFailed") },
				);
			}}
			open={open}
			size="md"
			submitDisabled={!sidecarReady || form.title.trim().length === 0}
			submitLabel={t("prCenter.createSubmit")}
			title={t("prCenter.createTitle")}
		>
			<p className="font-mono text-sc-sm text-(--sc-text-muted)">
				{t("prCenter.branches", { head: head ?? "?", base: base ?? "?" })}
			</p>
			{choices.length > 1 && (
				<Select
					label={t("prCenter.baseLabel")}
					onChange={e => set("picked", e.target.value)}
					options={choices.map(name => ({ value: name, label: name }))}
					value={base ?? ""}
				/>
			)}
			<div className="flex items-end gap-2">
				<div className="flex-1">
					<Input
						autoFocus
						label={t("prCenter.titleLabel")}
						maxLength={120}
						onChange={e => set("title", e.target.value)}
						placeholder={t("prCenter.titlePlaceholder")}
						value={form.title}
					/>
				</div>
				<Button
					disabled={!sidecarReady}
					disabledReason={notConnected}
					icon={<Sparkles />}
					loading={busy === "draft"}
					onClick={() =>
						sidecarReady &&
						busy !== "draft" &&
						void run(
							"draft",
							async () => {
								const res = rpcOk<RpcPrDraftResult | undefined>(await tabRpc.prDraft({ base, head }));
								if (res) setForm(cur => ({ ...cur, title: res.title, body: res.body }));
							},
							{ errorTitle: t("prCenter.draftFailed") },
						)
					}
					type="button"
					variant="secondary"
				>
					{t("prCenter.aiDraft")}
				</Button>
			</div>
			<MarkdownComposer
				label={t("prCenter.bodyLabel")}
				mentions={mentions}
				onChange={v => set("body", v)}
				onImage={file => uploadGithubImage(file, {})}
				placeholder={t("prCenter.bodyPlaceholder")}
				rows={10}
				value={form.body}
			/>
			<CheckLabel
				checked={form.draft}
				className="flex w-fit cursor-pointer items-center gap-2 text-sc-md text-(--sc-text)"
				label={t("prCenter.asDraft")}
				onChange={v => set("draft", v)}
			/>
		</FormModal>
	);
}
