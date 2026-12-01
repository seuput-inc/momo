/**
 * Settings › General › Local profiles (under the display profile, `ProfileSection`): this computer's profiles, each
 * its own space of projects and their sessions (contract `src/shared/profiles.ts`, files and rules in the core). Add,
 * rename, switch; delete is for good (no copy is kept), so it asks first, and the core refuses the active, the
 * default and any profile that still owns projects. Absent on a paired page, which has no profile channel.
 */
import { UserPlus, UsersRound } from "lucide-react";
import { useCallback, useId, useState } from "react";
import {
	DEFAULT_PROFILE_ID,
	type LocalProfile,
	PROFILE_NAME_MAX,
	type ProfilesRequest,
} from "../../../shared/profiles";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { profileLabel, useProfiles, useProfilesState } from "../../stores/profiles";
import { toastError } from "../../stores/toast";
import { webRuntime } from "../../web/runtime";
import { Button, ConfirmDialog, Input } from "../common";
import { SettingsRow, SettingsSection } from "./SettingsLayout";

export function LocalProfilesSection() {
	const t = useT();
	const newId = useId();
	const onLoadError = useCallback(
		(error: unknown) => toastError({ title: t("settings.profiles.loadFailed"), error }),
		[t],
	);
	const state = useProfilesState(onLoadError);
	const [name, setName] = useState("");
	const [renaming, setRenaming] = useState<{ id: string; draft: string } | null>(null);
	const [deleting, setDeleting] = useState<LocalProfile | null>(null);
	const [busy, setBusy] = useState(false);
	// A paired page has no profile channel (the core refuses it): this computer's windows only.
	if (typeof window === "undefined" || !window.omp?.profiles || webRuntime()) return null;

	const run = async (request: Exclude<ProfilesRequest, { action: "list" }>): Promise<boolean> => {
		setBusy(true);
		try {
			await useProfiles.getState().change(request);
			return true;
		} catch (error) {
			toastError({ title: t("settings.profiles.failed"), error });
			return false;
		} finally {
			setBusy(false);
		}
	};
	const tooLong = (text: string) => text.trim().length > PROFILE_NAME_MAX;
	const defaultLabel = t("settings.profiles.default");

	const commitRename = () => {
		if (!renaming) return;
		const next = renaming.draft.trim();
		const before = state?.profiles.find(profile => profile.id === renaming.id)?.name ?? "";
		if (!next || tooLong(next) || next === before) {
			setRenaming(null);
			return;
		}
		void run({ action: "rename", id: renaming.id, name: next }).then(ok => {
			if (ok) setRenaming(null);
		});
	};

	return (
		<SettingsSection
			description={t("settings.profiles.desc")}
			id="local-profiles"
			list
			title={t("settings.profiles.title")}
		>
			{state?.profiles.map(profile => {
				const active = profile.id === state.active;
				const label = profileLabel(profile, defaultLabel);
				const owns = profile.projects.length > 0;
				return (
					<SettingsRow
						control={
							renaming?.id === profile.id ? (
								<Input
									aria-label={t("settings.profiles.rename")}
									autoFocus
									error={
										tooLong(renaming.draft)
											? t("settings.gui.profileNameTooLong", { max: PROFILE_NAME_MAX })
											: undefined
									}
									onBlur={commitRename}
									onChange={event => setRenaming({ id: profile.id, draft: event.target.value })}
									onKeyDown={event => {
										if (isImeKeyEvent(event)) return;
										if (event.key === "Enter") event.currentTarget.blur();
										if (event.key === "Escape") setRenaming(null);
									}}
									spellCheck={false}
									value={renaming.draft}
								/>
							) : (
								<div className="flex flex-wrap justify-end gap-2">
									{!active && (
										<Button
											disabled={busy}
											onClick={() => void run({ action: "switch", id: profile.id })}
											size="sm"
											variant="secondary"
										>
											{t("settings.profiles.switch")}
										</Button>
									)}
									<Button
										disabled={busy}
										onClick={() => setRenaming({ id: profile.id, draft: label })}
										size="sm"
										variant="ghost"
									>
										{t("settings.profiles.rename")}
									</Button>
									{!active && profile.id !== DEFAULT_PROFILE_ID && (
										<Button
											disabled={busy || owns}
											disabledReason={owns ? t("ipcError.profile_not_empty") : undefined}
											onClick={() => setDeleting(profile)}
											size="sm"
											variant="danger-soft"
										>
											{t("common.delete")}
										</Button>
									)}
								</div>
							)
						}
						description={t("settings.profiles.projects", { count: profile.projects.length })}
						icon={<UsersRound />}
						id={`setting-profile-${profile.id}`}
						key={profile.id}
						label={active ? t("settings.profiles.activeLabel", { name: label }) : label}
					/>
				);
			})}
			<SettingsRow
				control={
					<form
						className="flex gap-2"
						onSubmit={event => {
							event.preventDefault();
							const next = name.trim();
							if (!next || tooLong(next)) return;
							void run({ action: "create", name: next }).then(ok => {
								if (ok) setName("");
							});
						}}
					>
						<Input
							disabled={state === null}
							error={tooLong(name) ? t("settings.gui.profileNameTooLong", { max: PROFILE_NAME_MAX }) : undefined}
							id={newId}
							onChange={event => setName(event.target.value)}
							placeholder={t("settings.profiles.newName")}
							spellCheck={false}
							value={name}
						/>
						<Button disabled={busy || state === null || !name.trim() || tooLong(name)} size="sm" type="submit">
							{t("settings.profiles.create")}
						</Button>
					</form>
				}
				htmlFor={newId}
				icon={<UserPlus />}
				id="setting-profile-new"
				label={t("settings.profiles.create")}
			/>
			<ConfirmDialog
				busy={busy}
				confirmLabel={t("common.delete")}
				message={t("settings.profiles.deleteBody")}
				onCancel={() => setDeleting(null)}
				onConfirm={() => {
					const target = deleting;
					if (!target) return;
					void run({ action: "delete", id: target.id, confirm: target.id }).then(() => setDeleting(null));
				}}
				open={deleting !== null}
				title={t("settings.profiles.deleteTitle", { name: deleting ? profileLabel(deleting, defaultLabel) : "" })}
			/>
		</SettingsSection>
	);
}
