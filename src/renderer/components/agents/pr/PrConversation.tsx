/**
 * Pull request conversation: comments, reviews, review threads (with diff context, inline reply and resolve),
 * timeline events, emoji reactions, and review composer.
 */
import { CheckCircle2, GitCommit, MessageSquare, SmilePlus, Sparkles, Tag, UserRound, XCircle } from "lucide-react";
import { type ReactNode, useRef, useState } from "react";
import {
	GITHUB_REACTIONS,
	type GithubImageMap,
	type GithubPrConversation,
	type GithubReactionContent,
	type GithubReactionCount,
	type GithubReviewThread,
	type GithubThreadComment,
	type GithubTimelineEvent,
} from "../../../../shared/github";
import type { RpcCommand, RpcPrComments, RpcPrDetail } from "../../../../shared/rpc-types";
import { DiffView } from "../../../lib/diff";
import { addressCommentsPrompt } from "../../../lib/fix-prompts";
import { type GithubLoad, github } from "../../../lib/github";
import { uploadGithubImage, useGithubImages } from "../../../lib/github-image";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { usePrCenterStore } from "../../../stores/pr-center";
import {
	Badge,
	type BadgeVariant,
	Card,
	Chip,
	Collapse,
	DisclosureButton,
	IconButton,
	InlineNotice,
	LinkButton,
	MarkdownComposer,
	Popover,
	Skeleton,
	TimeAgo,
} from "../../common";
import { ActionButton, RefreshButton, rpcOk, useAction } from "../shared";
import { handToPrCheckout } from "./PrActions";
import { useAssignable } from "./PrPeople";

const REACTION_GLYPH: Record<GithubReactionContent, string> = {
	THUMBS_UP: "👍",
	THUMBS_DOWN: "👎",
	LAUGH: "😄",
	HOORAY: "🎉",
	CONFUSED: "😕",
	HEART: "❤️",
	ROCKET: "🚀",
	EYES: "👀",
};
const REVIEW_STATE_TONE: Record<string, BadgeVariant> = { APPROVED: "success", CHANGES_REQUESTED: "error" };
const CONTEXT_LINES = 6;
const EVENT_ICON: Partial<Record<GithubTimelineEvent["kind"], ReactNode>> = {
	commit: <GitCommit aria-hidden />,
	labeled: <Tag aria-hidden />,
	unlabeled: <Tag aria-hidden />,
	assigned: <UserRound aria-hidden />,
	unassigned: <UserRound aria-hidden />,
	review_requested: <UserRound aria-hidden />,
};

/** Last `keep` lines of a diff hunk with adjusted header starts so gutter numbers stay accurate. */
export function hunkTail(hunk: string, keep = CONTEXT_LINES): string {
	const [header, ...lines] = hunk.split("\n");
	const found = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(header ?? "");
	if (!found || lines.length <= keep) return hunk;
	const dropped = lines.slice(0, lines.length - keep);
	const tail = lines.slice(lines.length - keep);
	const old = Number(found[1]) + dropped.filter(l => !l.startsWith("+")).length;
	const added = Number(found[2]) + dropped.filter(l => !l.startsWith("-")).length;
	const count = (sign: string) => tail.filter(l => !l.startsWith(sign)).length;
	return [`@@ -${old},${count("+")} +${added},${count("-")} @@`, ...tail].join("\n");
}

type Item =
	| { kind: "comment"; at: string; comment: GithubThreadComment }
	| { kind: "review"; at: string; review: GithubPrConversation["reviews"][number] }
	| { kind: "thread"; at: string; thread: GithubReviewThread }
	| { kind: "event"; at: string; event: GithubTimelineEvent };

function items(c: GithubPrConversation): Item[] {
	return [
		...c.comments.map(comment => ({ kind: "comment" as const, at: comment.createdAt, comment })),
		...c.reviews.map(review => ({ kind: "review" as const, at: review.createdAt, review })),
		...c.threads.map(thread => ({ kind: "thread" as const, at: thread.comments[0]?.createdAt ?? "", thread })),
		...c.timeline.map(event => ({ kind: "event" as const, at: event.createdAt, event })),
	].sort((a, b) => (a.at < b.at ? -1 : a.at > b.at ? 1 : 0));
}

function Reactions(p: { subjectId: string; reactions: readonly GithubReactionCount[]; onChanged: () => void }) {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const [picking, setPicking] = useState(false);
	const { busy, run } = useAction<"react">();
	const react = (content: GithubReactionContent, add: boolean) => {
		setPicking(false);
		void run("react", () => github({ op: "reaction", subjectId: p.subjectId, content, add }), {
			errorTitle: t("prCenter.reactions.failed"),
			onFinally: p.onChanged,
		});
	};
	return (
		<div className="flex flex-wrap items-center gap-1" data-pr-reactions>
			{p.reactions.map(r => (
				<Chip
					disabled={busy !== null}
					key={r.content}
					onPressedChange={pressed => react(r.content, pressed)}
					pressed={r.viewerHasReacted}
					tooltip={t(`prCenter.reactions.${r.content}`)}
				>
					<span aria-hidden>{REACTION_GLYPH[r.content]}</span>
					<span className="sr-only">{t(`prCenter.reactions.${r.content}`)}</span>
					<span className="tabular-nums">{r.count}</span>
				</Chip>
			))}
			<IconButton
				disabled={busy !== null}
				icon={<SmilePlus />}
				label={t("prCenter.reactions.add")}
				onClick={() => setPicking(true)}
				ref={anchor}
				size="sm"
			/>
			<Popover
				anchorRef={anchor}
				ariaLabel={t("prCenter.reactions.add")}
				onClose={() => setPicking(false)}
				open={picking}
			>
				<div className="flex gap-1">
					{GITHUB_REACTIONS.map(content => (
						<IconButton
							icon={<span aria-hidden>{REACTION_GLYPH[content]}</span>}
							key={content}
							label={t(`prCenter.reactions.${content}`)}
							onClick={() => react(content, !p.reactions.some(r => r.content === content && r.viewerHasReacted))}
							size="sm"
						/>
					))}
				</div>
			</Popover>
		</div>
	);
}

function CommentBody(p: {
	author: string;
	createdAt: string;
	badge?: ReactNode;
	body: string;
	images?: GithubImageMap;
	subjectId: string;
	reactions: readonly GithubReactionCount[];
	onChanged: () => void;
}) {
	const shown = useGithubImages(p.body, p.images);
	return (
		<div className="flex flex-col gap-1">
			<div className="flex flex-wrap items-center gap-2 text-sc-xs text-(--sc-text-muted)">
				<span className="text-(--sc-text-secondary)">@{p.author}</span>
				{p.badge}
				<TimeAgo className="ml-auto" iso={p.createdAt} />
			</div>
			{p.body.trim() && (
				<div className="text-sc-sm">
					<MarkdownRenderer content={shown} />
				</div>
			)}
			{p.subjectId && <Reactions onChanged={p.onChanged} reactions={p.reactions} subjectId={p.subjectId} />}
		</div>
	);
}

function Thread(p: {
	thread: GithubReviewThread;
	number: number;
	mentions: readonly string[];
	open: boolean;
	onChanged: () => void;
}) {
	const { thread, number, mentions, open: prOpen, onChanged } = p;
	const t = useT();
	const [shown, setShown] = useState(!thread.isResolved);
	const [replying, setReplying] = useState(false);
	const [text, setText] = useState("");
	const { busy, run } = useAction<"reply" | "resolve">();
	const first = thread.comments[0];
	const reply = () => {
		const commentId = first?.databaseId;
		if (!commentId || !text.trim()) return;
		void run("reply", () => github({ op: "thread_reply", number, commentId, body: text }), {
			errorTitle: t("prCenter.thread.replyFailed"),
			success: t("prCenter.thread.replied"),
			onSuccess: () => {
				setText("");
				setReplying(false);
			},
			onFinally: onChanged,
		});
	};
	return (
		<Card className="flex flex-col" data-pr-thread={thread.id} padding="none">
			<DisclosureButton
				className="gap-2 px-3 py-2 text-sc-xs hover:bg-(--sc-hover)"
				onToggle={() => setShown(!shown)}
				open={shown}
			>
				<span className="min-w-0 truncate font-mono text-(--sc-text-secondary)">
					{thread.path}
					{thread.line ? `:${thread.line}` : ""}
				</span>
				{thread.isResolved && <Badge variant="muted">{t("prCenter.thread.resolved")}</Badge>}
				<span className="ml-auto shrink-0 text-(--sc-text-muted)">
					{t("prCenter.thread.count", { count: String(thread.comments.length) })}
				</span>
			</DisclosureButton>
			<Collapse open={shown}>
				<div className="flex flex-col gap-3 border-t border-(--sc-line) px-3 py-3">
					{thread.diffHunk && (
						<div
							className="overflow-x-auto rounded-(--sc-radius-md) bg-(--sc-surface-sidebar) py-1"
							data-pr-thread-code
						>
							<DiffView diff={hunkTail(thread.diffHunk)} filePath={thread.path} />
						</div>
					)}
					{thread.comments.map(c => (
						<CommentBody
							author={c.author}
							body={c.body}
							createdAt={c.createdAt}
							images={c.images}
							key={c.id}
							onChanged={onChanged}
							reactions={c.reactions}
							subjectId={c.id}
						/>
					))}
					{prOpen && (
						<div className="flex flex-wrap items-center gap-2">
							{replying ? (
								<div className="flex w-full flex-col gap-2">
									<MarkdownComposer
										ariaLabel={t("prCenter.thread.replyLabel")}
										mentions={mentions}
										onChange={setText}
										onImage={file => uploadGithubImage(file)}
										onSubmit={reply}
										placeholder={t("prCenter.thread.replyLabel")}
										rows={2}
										value={text}
									/>
									<div className="flex justify-end gap-2">
										<ActionButton onClick={() => setReplying(false)} variant="ghost">
											{t("common.cancel")}
										</ActionButton>
										<ActionButton
											disabled={!text.trim() || !first?.databaseId}
											loading={busy === "reply"}
											onClick={reply}
											variant="primary"
										>
											{t("prCenter.thread.reply")}
										</ActionButton>
									</div>
								</div>
							) : (
								<>
									<LinkButton onClick={() => setReplying(true)}>{t("prCenter.thread.reply")}</LinkButton>
									<ActionButton
										className="ml-auto"
										loading={busy === "resolve"}
										onClick={() =>
											void run(
												"resolve",
												() =>
													github({
														op: "thread_resolve",
														threadId: thread.id,
														resolved: !thread.isResolved,
													}),
												{ errorTitle: t("prCenter.thread.resolveFailed"), onFinally: onChanged },
											)
										}
										variant="ghost"
									>
										{t(thread.isResolved ? "prCenter.thread.unresolve" : "prCenter.thread.resolve")}
									</ActionButton>
								</>
							)}
						</div>
					)}
				</div>
			</Collapse>
		</Card>
	);
}

/** Worded comments, reviews, and unresolved thread comments formatted for agent handoff. */
export function reviewFeedback(conversation: GithubPrConversation): RpcPrComments["entries"] {
	const base = ({
		author,
		body,
		createdAt,
		url,
	}: {
		author: string;
		body: string;
		createdAt: string;
		url: string;
	}) => ({
		author,
		body,
		createdAt,
		url,
	});
	return [
		...conversation.comments.map(c => ({ kind: "comment" as const, ...base(c) })),
		...conversation.reviews.map(r => ({ kind: "review" as const, ...base(r), state: r.state })),
		...conversation.threads
			.filter(thread => !thread.isResolved)
			.flatMap(thread =>
				thread.comments.map(c => ({
					kind: "inline" as const,
					...base(c),
					path: thread.path,
					...(thread.line ? { line: thread.line } : {}),
				})),
			),
	].filter(entry => entry.body.trim());
}

type ReviewAction = "comment" | "approve" | "request_changes";

export function PrConversation({ detail, load }: { detail: RpcPrDetail; load: GithubLoad<GithubPrConversation> }) {
	const t = useT();
	const mentions = useAssignable();
	const number = detail.number;
	const [text, setText] = useState("");
	const { busy, run } = useAction<ReviewAction | "agent">();
	const conversation = load.data;
	const open = !detail.state || detail.state === "OPEN";

	const submit = (event: ReviewAction) => {
		const command: RpcCommand =
			event === "comment"
				? { type: "pr_comment", number, body: text }
				: { type: "pr_review", number, event, body: text };
		void run(event, async () => rpcOk(await window.omp.rpc.command(command)), {
			errorTitle: t("prCenter.review.failed"),
			success: t(`prCenter.review.done.${event}`),
			onSuccess: () => {
				setText("");
				load.reload();
				if (event !== "comment") void usePrCenterStore.getState().reloadSelected();
			},
		});
	};

	const list = conversation ? items(conversation) : [];
	const feedback = conversation ? reviewFeedback(conversation) : [];
	return (
		<section aria-label={t("prCenter.section.conversation")} className="flex flex-col gap-2">
			<div className="flex items-center gap-2">
				<h3 className="text-sc-sm font-semibold text-(--sc-text-secondary)">
					{t("prCenter.section.conversation")}
					{conversation &&
						` (${conversation.comments.length + conversation.reviews.length + conversation.threads.length})`}
				</h3>
				<ActionButton
					className="ml-auto"
					disabled={busy !== null || feedback.length === 0}
					icon={<Sparkles />}
					loading={busy === "agent"}
					onClick={() =>
						void run(
							"agent",
							() =>
								handToPrCheckout(number, cwd =>
									addressCommentsPrompt({
										number,
										title: detail.title,
										url: detail.url,
										comments: feedback,
										cwd,
									}),
								),
							{ errorTitle: t("prCenter.review.failed") },
						)
					}
					variant="ghost"
				>
					{t("fixWithAgent.addressComments")}
				</ActionButton>
				<RefreshButton loading={load.loading} onClick={load.reload} size="sm" />
			</div>
			{load.error && <InlineNotice detail={load.error} live title={t("prCenter.review.loadFailed")} tone="danger" />}
			{!conversation && !load.error ? (
				<div aria-label={t("prCenter.loading")} className="flex flex-col gap-2" role="status">
					{[0, 1].map(i => (
						<Card aria-hidden className="flex flex-col gap-2" key={i} padding="sm">
							<Skeleton className="h-3 w-32" />
							<Skeleton className="h-3 w-[80%]" />
						</Card>
					))}
				</div>
			) : conversation && list.length === 0 ? (
				<p className="text-sc-sm text-(--sc-text-muted)">{t("prCenter.review.none")}</p>
			) : (
				<ul className="flex flex-col gap-2">
					{list.map((item, index) => {
						const key = `${item.kind}:${item.at}:${index}`;
						if (item.kind === "event") {
							const ev = item.event;
							return (
								<li
									className="flex items-center gap-2 px-1 text-sc-xs text-(--sc-text-muted) [&>svg]:size-(--sc-icon-sm) [&>svg]:shrink-0"
									data-pr-event={ev.kind}
									key={key}
								>
									{EVENT_ICON[ev.kind] ?? <MessageSquare aria-hidden />}
									<span className="min-w-0 truncate">
										{t(`prCenter.timeline.${ev.kind}`, { actor: ev.actor, subject: ev.subject ?? "" })}
									</span>
									{ev.sha && <span className="font-mono">{ev.sha}</span>}
									<TimeAgo className="ml-auto shrink-0" iso={ev.createdAt} />
								</li>
							);
						}
						if (item.kind === "thread")
							return (
								<li key={key}>
									<Thread
										mentions={mentions}
										number={number}
										onChanged={load.reload}
										open={open}
										thread={item.thread}
									/>
								</li>
							);
						const entry = item.kind === "comment" ? item.comment : item.review;
						const state = item.kind === "review" ? item.review.state : null;
						return (
							<li key={key}>
								<Card padding="sm">
									<CommentBody
										author={entry.author}
										badge={
											state && (
												<Badge variant={REVIEW_STATE_TONE[state] ?? "default"}>
													{t(`prCenter.review.state.${state}`)}
												</Badge>
											)
										}
										body={entry.body}
										createdAt={entry.createdAt}
										images={entry.images}
										onChanged={load.reload}
										reactions={entry.reactions}
										subjectId={entry.id}
									/>
								</Card>
							</li>
						);
					})}
				</ul>
			)}
			{open && (
				<div className="flex flex-col gap-2 pt-1">
					<MarkdownComposer
						ariaLabel={t("prCenter.review.placeholder")}
						mentions={mentions}
						onChange={setText}
						onImage={file => uploadGithubImage(file)}
						onSubmit={() => text.trim() && submit("comment")}
						placeholder={t("prCenter.review.placeholder")}
						rows={3}
						value={text}
					/>
					<div className="flex flex-wrap justify-end gap-2">
						{(
							[
								["comment", "comment", <MessageSquare key="c" />, true, "secondary"],
								["request_changes", "requestChanges", <XCircle key="x" />, true, "secondary"],
								["approve", "approve", <CheckCircle2 key="a" />, false, "primary"],
							] as const
						).map(([action, labelKey, icon, needsText, variant]) => (
							<ActionButton
								disabled={busy !== null || (needsText && !text.trim())}
								icon={icon}
								key={action}
								loading={busy === action}
								onClick={() => submit(action)}
								variant={variant}
							>
								{t(`prCenter.review.${labelKey}`)}
							</ActionButton>
						))}
					</div>
				</div>
			)}
		</section>
	);
}
