import { useCallback, useId, useState } from "react";
import {
	DEFAULT_PROFILE_ID,
	type LocalProfile,
	PROFILE_NAME_MAX,
	type ProfilesRequest,
} from "../../../shared/profiles";
import { useT } from "../../lib/i18n";
import { profileLabel, useProfiles, useProfilesState } from "../../stores/profiles";
import { toastError } from "../../stores/toast";
import { webRuntime } from "../../web/runtime";
import { Button, ConfirmDialog, Input } from "../common";
import { SettingsRow, SettingsSection } from "./SettingsLayout";
import { onDraftKeyDown, useAsyncAction, useConfirm } from "./shared";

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
	const deleteConfirm = useConfirm<LocalProfile>();
	const action = useAsyncAction();
	// A paired page has no profile channel (the core refuses it): this computer's windows only.
	if (typeof window === "undefined" || !window.omp?.profiles || webRuntime()) return null;

	const run = (request: Exclude<ProfilesRequest, { action: "list" }>) =>
		action.run(() => useProfiles.getState().change(request), t("settings.profiles.failed"));
	const busy = action.busy;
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
		<SettingsSection id="local-profiles" list title={t("settings.profiles.title")}>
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
									onKeyDown={event =>
										onDraftKeyDown(event, {
											onEnter: target => target.blur(),
											onEscape: () => setRenaming(null),
										})
									}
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
											onClick={() => deleteConfirm.ask(profile)}
											size="sm"
											variant="danger-soft"
										>
											{t("common.delete")}
										</Button>
									)}
								</div>
							)
						}
						status={t("settings.profiles.projects", { count: profile.projects.length })}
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
				id="setting-profile-new"
				label={t("settings.profiles.create")}
			/>
			<ConfirmDialog
				busy={busy}
				confirmLabel={t("common.delete")}
				consequence={t("settings.profiles.deleteBody")}
				onCancel={deleteConfirm.cancel}
				onConfirm={() =>
					deleteConfirm.confirm(target => run({ action: "delete", id: target.id, confirm: target.id }))
				}
				open={deleteConfirm.target !== null}
				title={t("settings.profiles.deleteTitle", {
					name: deleteConfirm.target ? profileLabel(deleteConfirm.target, defaultLabel) : "",
				})}
			/>
		</SettingsSection>
	);
}
