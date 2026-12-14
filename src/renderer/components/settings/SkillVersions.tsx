import { ArrowUpCircle, History, Pencil } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { HubSkill, SkillHubCall, SkillHubParams, SkillPreview } from "../../../shared/skills-hub";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { useSkillLabels } from "../../locales/skills-hub";
import { toast, toastError } from "../../stores/toast";
import { AsyncSection, Badge, Button, TextArea, TimeAgo } from "../common";

export function skillRef({ name, bot, scope, digest }: HubSkill) {
	return { name, bot, scope, digest };
}

export function SkillVersions({
	skill,
	ask,
	refresh,
}: {
	skill: HubSkill;
	ask: SkillHubCall;
	refresh: () => Promise<void>;
}) {
	const l = useSkillLabels();
	const t = useT();
	const [data, setData] = useState<SkillPreview>();
	const [error, setError] = useState<string | null>(null);
	const [editing, setEditing] = useState<string | null>(null);
	const [busy, setBusy] = useState(false);
	const [retry, setRetry] = useState(0);
	const { scope, bot, name, digest } = skill;
	const load = useCallback(
		() => ask({ action: "preview", scope, bot, name, digest }),
		[ask, scope, bot, name, digest],
	);
	// biome-ignore lint/correctness/useExhaustiveDependencies: retry explicitly repeats this read
	useEffect(() => {
		let alive = true;
		setError(null);
		void load()
			.then(value => {
				if (alive) setData(value);
			})
			.catch(cause => {
				if (alive) setError(String(cause));
			});
		return () => {
			alive = false;
		};
	}, [load, retry]);
	const run = async (params: SkillHubParams) => {
		setBusy(true);
		try {
			await ask(params);
			setEditing(null);
			await refresh();
			toast({ variant: "success", message: l.updated });
		} catch (error) {
			toastError({ title: t("settings.skills.saveFailed"), error });
		} finally {
			setBusy(false);
		}
	};
	const ref = skillRef(skill);
	return (
		<AsyncSection loading={!data && !error} hasData={!!data} error={error} onRetry={() => setRetry(v => v + 1)}>
			{data && (
				<div className="flex min-w-0 flex-col gap-2 py-2">
					<div className="flex flex-wrap items-center gap-2">
						<Badge variant="success">
							{l.success} {skill.successes}
						</Badge>
						<Badge variant={skill.failures ? "warning" : "muted"}>
							{l.failure} {skill.failures}
						</Badge>
						<span className="flex-1" />
						{editing === null && (
							<>
								{skill.scope !== "global" && (
									<Button
										size="sm"
										variant="ghost"
										icon={<ArrowUpCircle />}
										disabled={busy}
										onClick={() => void run({ ...ref, action: "promote" })}
									>
										{l.promote}
									</Button>
								)}
								{data.markdown !== undefined && (
									<Button
										size="sm"
										icon={<Pencil />}
										disabled={busy}
										onClick={() => setEditing(data.markdown ?? "")}
									>
										{t("common.edit")}
									</Button>
								)}
							</>
						)}
					</div>
					{editing !== null ? (
						<>
							<TextArea
								mono
								label={l.file}
								spellCheck={false}
								rows={10}
								value={editing}
								onChange={e => setEditing(e.target.value)}
							/>
							<div className="flex justify-end gap-2">
								<Button variant="ghost" disabled={busy} onClick={() => setEditing(null)}>
									{t("common.cancel")}
								</Button>
								<Button
									variant="primary"
									disabled={busy || !editing.trim() || editing === data.markdown}
									onClick={() => void run({ ...ref, action: "save", content: editing })}
								>
									{t("common.save")}
								</Button>
							</div>
						</>
					) : (
						<div className="max-h-72 overflow-y-auto wrap-anywhere text-sc-sm">
							<MarkdownRenderer content={data.content} />
						</div>
					)}
					{!!data.versions.length && (
						<div className="flex flex-col gap-1 border-t border-(--sc-line) pt-2">
							<strong className="text-sc-xs">{l.history}</strong>
							{data.patches.map(p => (
								<span key={p.version} className="wrap-anywhere text-sc-xs text-(--sc-text-muted)">
									v{p.version} · {p.reason}
								</span>
							))}
							{data.versions.map(v => (
								<div
									key={v.version}
									className="flex min-h-9 flex-wrap items-center gap-2 text-sc-xs tabular-nums"
								>
									<Badge>v{v.version}</Badge>
									{l.success} {v.successes} · {l.failure} {v.failures}
									{v.at && <TimeAgo iso={new Date(v.at).toISOString()} />}
									<span className="flex-1" />
									{v.available ? (
										<Button
											icon={<History />}
											size="sm"
											disabled={busy || editing !== null}
											onClick={() => void run({ ...ref, action: "rollback", version: v.version })}
										>
											{l.rollback}
										</Button>
									) : (
										l.noSnapshot
									)}
								</div>
							))}
						</div>
					)}
				</div>
			)}
		</AsyncSection>
	);
}
