/**
 * A GitHub run wait in the schedule dialog: the repository (`owner/name`), the number of the one Actions run it waits
 * for, the conclusion it wants (any finish by default) and an optional deadline. The core binds the wait to the run's
 * id and the repository's immutable id (GitHub names the id at its first read); a saved wait shows the id it is bound
 * to, which stays while the repository and run are unchanged. It runs once: on that run's finish, or at the deadline.
 */
import { GITHUB_RUN_CONCLUSIONS, type GithubRunConclusion } from "../../../../shared/schedules";
import { useT } from "../../../lib/i18n";
import { Input, Select } from "../../common";

/** A GitHub run wait as the form edits it. */
export interface GithubRunForm {
	repo: string;
	/** The run's number as typed. */
	run: string;
	conclusion: GithubRunConclusion | "";
	/** `datetime-local` text in this computer's time; "" = no deadline. */
	by: string;
	/** The repository id the saved wait is bound to: kept while the repository and run stay the same. */
	bound: { repo: string; run: number; repoId: number } | null;
}

export function GithubRunFields({
	value,
	onChange,
	error,
}: {
	value: GithubRunForm;
	onChange: (value: GithubRunForm) => void;
	error?: string;
}) {
	const t = useT();
	const set = <K extends keyof GithubRunForm>(key: K, next: GithubRunForm[K]) => onChange({ ...value, [key]: next });
	const bound =
		value.bound && value.bound.repo === value.repo.trim() && String(value.bound.run) === value.run.trim()
			? value.bound.repoId
			: null;
	return (
		<div className="flex flex-col gap-2" data-schedule-github-run>
			<Input
				hint={
					bound === null
						? t("schedules.field.githubRepoHint")
						: t("schedules.field.githubRepoId", { id: String(bound) })
				}
				label={t("schedules.field.githubRepo")}
				mono
				onChange={event => set("repo", event.target.value)}
				placeholder="owner/name"
				value={value.repo}
			/>
			<Input
				data-schedule-github-run-id
				error={error}
				hint={t("schedules.field.githubRunHint")}
				inputMode="numeric"
				label={t("schedules.field.githubRun")}
				mono
				onChange={event => set("run", event.target.value)}
				value={value.run}
			/>
			<Select
				data-schedule-github-conclusion
				label={t("schedules.field.githubConclusion")}
				onChange={event => set("conclusion", event.target.value as GithubRunConclusion | "")}
				options={[
					{ value: "", label: t("schedules.field.githubConclusionAny") },
					...GITHUB_RUN_CONCLUSIONS.map(conclusion => ({
						value: conclusion,
						label: t(`schedules.conclusion.${conclusion}`),
					})),
				]}
				value={value.conclusion}
			/>
			<Input
				hint={t("schedules.field.githubByHint")}
				label={t("schedules.field.githubBy")}
				onChange={event => set("by", event.target.value)}
				type="datetime-local"
				value={value.by}
			/>
		</div>
	);
}
