/**
 * A project header's "Move to profile…" (this computer's projects only; loaded with `ProjectDialogs`): moves the
 * project, its sessions, its worktrees and its sidebar entries to another local profile. The core stages the move and
 * refuses one that no longer applies (the project moved in another window, the target already has that folder, a
 * session of it is working); a namesake in the target stays a separate project, and the toast says so.
 */
import { useCallback, useEffect, useId, useState } from "react";
import { sameProjectPath } from "../../../../shared/sidebar-projects";
import { useT } from "../../../lib/i18n";
import { profileLabel, useProfiles, useProfilesState } from "../../../stores/profiles";
import { toast, toastError } from "../../../stores/toast";
import { Button, ChoiceList, Modal } from "../../common";

export function ProjectProfileDialog({ cwd, name, onClose }: { cwd: string; name: string; onClose: () => void }) {
	const t = useT();
	const labelId = useId();
	const onLoadError = useCallback(
		(error: unknown) => toastError({ title: t("settings.profiles.loadFailed"), error }),
		[t],
	);
	const state = useProfilesState(onLoadError);
	// The profile that owned the project when this dialog opened, read fresh then (never a list kept from before): a
	// move sends it as the source, so one another window made since (or a switch there) is the core's `profile_stale`,
	// never a move from whichever profile is active at submit.
	const [from, setFrom] = useState<string | null>(null);
	useEffect(() => {
		let open = true;
		useProfiles
			.getState()
			.load()
			.then(loaded => {
				if (!open || !loaded) return;
				const owner = loaded.profiles.find(profile => profile.projects.some(path => sameProjectPath(path, cwd)));
				setFrom(current => current ?? owner?.id ?? loaded.active);
			})
			.catch(() => undefined);
		return () => {
			open = false;
		};
	}, [cwd]);
	const [chosen, setChosen] = useState<string | null>(null);
	const [busy, setBusy] = useState(false);
	const defaultLabel = t("settings.profiles.default");
	const others = from ? (state?.profiles.filter(profile => profile.id !== from) ?? []) : [];
	const target = others.find(profile => profile.id === chosen) ?? null;

	const move = async () => {
		if (!from || !target) return;
		setBusy(true);
		try {
			const moved = await useProfiles.getState().change({ action: "transfer", path: cwd, from, to: target.id });
			const profile = profileLabel(target, defaultLabel);
			toast({ variant: "success", message: t("sidebar.profile.moved", { name, profile }) });
			if ((moved.sameName ?? []).length > 0)
				toast({ variant: "info", message: t("sidebar.profile.sameName", { name, profile }) });
			onClose();
		} catch (error) {
			toastError({ title: t("sidebar.profile.moveFailed"), error });
		} finally {
			setBusy(false);
		}
	};

	return (
		<Modal
			footer={
				<>
					<Button onClick={onClose} variant="secondary">
						{t("common.cancel")}
					</Button>
					<Button
						disabled={!target || busy}
						form="project-profile-move"
						loading={busy}
						type="submit"
						variant="primary"
					>
						{t("sidebar.profile.move")}
					</Button>
				</>
			}
			onClose={onClose}
			open
			size="sm"
			title={t("sidebar.profile.moveTitle", { name })}
		>
			<form
				className="flex flex-col gap-3"
				data-project-profile-dialog=""
				id="project-profile-move"
				onSubmit={event => {
					event.preventDefault();
					void move();
				}}
			>
				<p className="text-sc-sm text-(--sc-text-secondary)" id={labelId}>
					{state && from && others.length === 0 ? t("sidebar.profile.none") : t("sidebar.profile.moveDesc")}
				</p>
				{others.length > 0 && (
					<ChoiceList
						choices={others.map(profile => ({ key: profile.id, label: profileLabel(profile, defaultLabel) }))}
						labelledBy={labelId}
						mode="single"
						onChoose={setChosen}
						selected={new Set(chosen ? [chosen] : [])}
					/>
				)}
			</form>
		</Modal>
	);
}
