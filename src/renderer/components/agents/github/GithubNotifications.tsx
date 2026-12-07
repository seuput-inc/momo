import { Bell, CheckCheck, ExternalLink, MailOpen } from "lucide-react";
import { useState } from "react";
import { cx, formatTimeAgo } from "../../../lib/format";
import { github, useGithubLoad } from "../../../lib/github";
import { githubNotificationReasonLabel, githubNotificationTypeLabel } from "../../../lib/github-state";
import { useT } from "../../../lib/i18n";
import { openExternal } from "../../../lib/open-external";
import { Badge, IconButton } from "../../common";
import { ActionButton, LoadSection, RefreshButton, StateTabs } from "../shared";
import { type GithubSectionProps, GithubToolbar, useGithubMutation } from "./shared";

/** The signed-in account's notifications on the chosen host (no repository needed). */
export function GithubNotifications({ target, targetKey }: Pick<GithubSectionProps, "target" | "targetKey">) {
	const t = useT();
	const [all, setAll] = useState(false);
	const { busy, run } = useGithubMutation();
	const host = target.host ? { host: target.host } : {};
	const list = useGithubLoad({ ...host, op: "notification_list", all }, `${targetKey}|${all}`);
	const rows = list.data ?? [];
	const unread = rows.filter(row => row.unread).length;
	return (
		<>
			<GithubToolbar>
				<StateTabs
					active={all ? "all" : "unread"}
					ariaLabel={t("github.notifications.filter")}
					labelFor={id => t(`github.notifications.${id}`)}
					onChange={id => setAll(id === "all")}
					values={["unread", "all"] as const}
				/>
				<ActionButton
					disabled={unread === 0}
					icon={<CheckCheck />}
					loading={busy === "all"}
					onClick={() =>
						void run("all", () => github({ ...host, op: "notification_read_all" }), {
							success: t("github.notifications.allRead"),
							onSuccess: list.reload,
						})
					}
				>
					{t("github.notifications.markAllRead")}
				</ActionButton>
				<RefreshButton className="ml-auto" loading={list.loading} onClick={list.reload} />
			</GithubToolbar>
			<div className="min-h-0 flex-1 overflow-y-auto px-4 py-2 min-[1280px]:px-8">
				<LoadSection
					empty={rows.length === 0}
					emptyLabel={t(all ? "github.notifications.emptyAll" : "github.notifications.empty")}
					hasData={rows.length > 0}
					load={list}
				>
					<ul aria-label={t("github.notifications.list")} className="flex flex-col">
						{rows.map(row => (
							<li
								className="flex items-center gap-3 border-b border-(--sc-line) px-2 py-2"
								data-github-notification={row.id}
								key={row.id}
							>
								<Bell
									aria-hidden
									className={cx(
										"size-(--sc-icon-sm) shrink-0",
										row.unread ? "text-(--sc-accent)" : "text-(--sc-text-subtle)",
									)}
								/>
								<span className="sr-only">
									{t(row.unread ? "github.notifications.unreadMark" : "github.notifications.readMark")}
								</span>
								<div className="min-w-0 flex-1">
									<div
										className={cx(
											"truncate text-sc-md",
											row.unread ? "text-(--sc-text)" : "text-(--sc-text-muted)",
										)}
									>
										{row.title}
									</div>
									<div className="flex flex-wrap items-center gap-2 text-sc-xs text-(--sc-text-muted)">
										<span className="font-mono">{row.repo}</span>
										<Badge variant="muted">
											<span data-github-notification-type>{githubNotificationTypeLabel(t, row.type)}</span>
										</Badge>
										<span data-github-notification-reason>
											{githubNotificationReasonLabel(t, row.reason)}
										</span>
										<span>{formatTimeAgo(row.updatedAt)}</span>
									</div>
								</div>
								{row.url && (
									<IconButton
										icon={<ExternalLink />}
										label={t("github.openOnGithubFor", { title: row.title })}
										onClick={() => openExternal(row.url)}
										size="sm"
									/>
								)}
								{row.unread && (
									<IconButton
										icon={<MailOpen />}
										label={t("github.notifications.markRead", { title: row.title })}
										loading={busy === row.id}
										onClick={() =>
											void run(row.id, () => github({ ...host, op: "notification_read", id: row.id }), {
												onSuccess: list.reload,
											})
										}
										size="sm"
									/>
								)}
							</li>
						))}
					</ul>
				</LoadSection>
			</div>
		</>
	);
}
