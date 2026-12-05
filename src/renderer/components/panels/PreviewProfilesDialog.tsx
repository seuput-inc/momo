/**
 * The Preview's opt-in persistent profiles and their extensions (absorb item 77 unit 19, P03·P04; owner-approved
 * 1 Dec 2026), from the Preview's Page options › Profiles… and Settings › General. Loaded only when opened.
 *
 * A tab is temporary by default. A persistent profile keeps its sign-ins and extensions in a browser of its own on this
 * computer; deleting it (after a confirmation) closes its tabs and removes all it kept. An extension is checked by the
 * shell and added only to the profile it was picked for; one asking for permissions beyond a page needs the person's
 * explicit consent. Only this computer's own Momo window manages them (main refuses any paired device or web page).
 */
import { Plus, Puzzle, Trash2, UserRound } from "lucide-react";
import { type FormEvent, useCallback, useEffect, useId, useState } from "react";
import {
	PREVIEW_PROFILE_LIMIT,
	type PreviewExtensionReview,
	type PreviewProfile,
	previewProfileName,
} from "../../../shared/preview-profiles";
import { useT } from "../../lib/i18n";
import { toastError } from "../../stores/toast";
import { AsyncSection, Badge, Button, Checkbox, ConfirmDialog, Input, Modal } from "../common";

export interface PreviewProfilesDialogProps {
	open: boolean;
	onClose: () => void;
	/** Opens a new tab in `profile` (null: the temporary default); absent where there is no Preview to open it in. */
	onOpenTab?: (profile: string | null) => void;
}

export default function PreviewProfilesDialog({ open, onClose, onOpenTab }: PreviewProfilesDialogProps) {
	const t = useT();
	const nameId = useId();
	const consentId = useId();
	const [profiles, setProfiles] = useState<PreviewProfile[] | null>(null);
	const [error, setError] = useState<string | null>(null);
	const [name, setName] = useState("");
	const [busy, setBusy] = useState(false);
	const [deleting, setDeleting] = useState<PreviewProfile | null>(null);
	const [review, setReview] = useState<PreviewExtensionReview | null>(null);
	const [consent, setConsent] = useState(false);
	const load = useCallback(() => {
		setError(null);
		window.omp.preview
			.profiles({ action: "list" })
			.then(setProfiles, reason => setError(reason instanceof Error ? reason.message : String(reason)));
	}, []);
	useEffect(() => {
		if (open) load();
	}, [open, load]);
	/** Runs one change; the shell's answer is the new list (or null when a step has none). */
	const run = async <T,>(change: () => Promise<T>, then?: (value: T) => void) => {
		setBusy(true);
		try {
			const value = await change();
			if (Array.isArray(value)) setProfiles(value as PreviewProfile[]);
			then?.(value);
		} catch (reason) {
			toastError({ title: t("panel.preview.profiles.failed"), error: reason });
		} finally {
			setBusy(false);
		}
	};
	const valid = previewProfileName(name);
	const create = (event: FormEvent) => {
		event.preventDefault();
		if (!valid) return;
		void run(
			() => window.omp.preview.profiles({ action: "create", name: valid }),
			() => setName(""),
		);
	};
	const pickExtension = (profile: string) =>
		void run(
			() => window.omp.preview.profiles({ action: "pickExtension", profile }),
			picked => {
				setConsent(false);
				setReview(picked);
			},
		);
	const closeReview = (keep: boolean) => {
		const current = review;
		if (!current) return;
		setReview(null);
		void run(() =>
			keep
				? window.omp.preview.profiles({
						action: "addExtension",
						profile: current.profile,
						token: current.token,
						consent: current.dangerous.length > 0 && consent,
					})
				: window.omp.preview.profiles({
						action: "discardExtension",
						profile: current.profile,
						token: current.token,
					}),
		);
	};
	const reviewedProfile = profiles?.find(profile => profile.id === review?.profile)?.name ?? "";
	return (
		<>
			<Modal
				onClose={onClose}
				open={open && !deleting && !review}
				size="md"
				title={t("panel.preview.profiles.title")}
			>
				<div className="flex flex-col gap-3" data-preview-profiles>
					<div className="flex min-w-0 items-center gap-2 rounded-(--sc-radius-md) border border-(--sc-line) p-2">
						<div className="min-w-0 flex-1">
							<div className="text-sc-sm font-medium text-(--sc-text)">
								{t("panel.preview.profiles.temporary")}
							</div>
							<div className="text-sc-xs text-(--sc-text-muted)">
								{t("panel.preview.profiles.temporaryDesc")}
							</div>
						</div>
						{onOpenTab && (
							<Button onClick={() => onOpenTab(null)} size="sm" variant="secondary">
								{t("panel.preview.profiles.openTab")}
							</Button>
						)}
					</div>
					<AsyncSection
						empty={profiles?.length === 0}
						emptyLabel={t("panel.preview.profiles.none")}
						error={error}
						hasData={profiles !== null}
						loading={profiles === null && !error}
						onRetry={load}
					>
						<ul className="flex flex-col gap-2">
							{profiles?.map(profile => (
								<li
									className="flex flex-col gap-2 rounded-(--sc-radius-md) border border-(--sc-line) p-2"
									data-preview-profile={profile.id}
									key={profile.id}
								>
									<div className="flex min-w-0 items-center gap-2">
										<UserRound aria-hidden className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
										<span className="min-w-0 flex-1 truncate text-sc-sm font-medium text-(--sc-text)">
											{profile.name}
										</span>
										<Badge size="xs" variant="accent">
											{t("panel.preview.profiles.persistent")}
										</Badge>
										{onOpenTab && !profile.deleting && (
											<Button onClick={() => onOpenTab(profile.id)} size="sm" variant="secondary">
												{t("panel.preview.profiles.openTab")}
											</Button>
										)}
										<Button
											disabled={busy}
											icon={<Trash2 />}
											onClick={() => setDeleting(profile)}
											size="sm"
											variant="danger-soft"
										>
											{t("panel.preview.profiles.delete")}
										</Button>
									</div>
									{profile.deleting && (
										<div className="text-sc-xs text-(--sc-warning)">
											{t("panel.preview.profiles.deleting")}
										</div>
									)}
									<div className="flex flex-col gap-1 ps-6">
										<div className="text-sc-xs font-medium text-(--sc-text-secondary)">
											{t("panel.preview.profiles.extensions")}
										</div>
										{profile.extensions.length === 0 ? (
											<div className="text-sc-xs text-(--sc-text-muted)">
												{t("panel.preview.profiles.noExtensions")}
											</div>
										) : (
											<ul className="flex flex-col gap-1">
												{profile.extensions.map(extension => (
													<li
														className="flex min-w-0 items-center gap-2"
														data-preview-extension={extension.key}
														key={extension.key}
													>
														<Puzzle
															aria-hidden
															className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)"
														/>
														<span className="min-w-0 flex-1 truncate text-sc-xs text-(--sc-text)">
															{extension.name} {extension.version}
														</span>
														<Button
															disabled={busy}
															onClick={() =>
																void run(() =>
																	window.omp.preview.profiles({
																		action: "revokeExtension",
																		profile: profile.id,
																		key: extension.key,
																	}),
																)
															}
															size="sm"
															variant="ghost"
														>
															{t("panel.preview.profiles.revoke")}
														</Button>
													</li>
												))}
											</ul>
										)}
										{!profile.deleting && (
											<div>
												<Button
													disabled={busy}
													icon={<Plus />}
													onClick={() => pickExtension(profile.id)}
													size="sm"
													variant="ghost"
												>
													{t("panel.preview.profiles.addExtension")}
												</Button>
											</div>
										)}
									</div>
								</li>
							))}
						</ul>
					</AsyncSection>
					<form className="flex items-end gap-2" onSubmit={create}>
						<Input
							className="flex-1"
							id={nameId}
							label={t("panel.preview.profiles.name")}
							maxLength={60}
							onChange={event => setName(event.target.value)}
							value={name}
						/>
						<Button
							disabled={busy || !valid || (profiles?.length ?? 0) >= PREVIEW_PROFILE_LIMIT}
							type="submit"
							variant="primary"
						>
							{t("panel.preview.profiles.create")}
						</Button>
					</form>
				</div>
			</Modal>
			<ConfirmDialog
				busy={busy}
				consequence={t("panel.preview.profiles.deleteMessage")}
				onCancel={busy ? null : () => setDeleting(null)}
				onConfirm={() => {
					const target = deleting;
					if (!target) return;
					void run(
						() => window.omp.preview.profiles({ action: "delete", id: target.id }),
						() => setDeleting(null),
					);
				}}
				open={open && deleting !== null}
				title={t("panel.preview.profiles.deleteTitle", { name: deleting?.name ?? "" })}
			/>
			<Modal
				footer={
					<>
						<Button onClick={() => closeReview(false)} variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button
							disabled={busy || (review !== null && review.dangerous.length > 0 && !consent)}
							onClick={() => closeReview(true)}
							variant="primary"
						>
							{t("panel.preview.profiles.add")}
						</Button>
					</>
				}
				onClose={() => closeReview(false)}
				open={open && review !== null}
				size="sm"
				title={t("panel.preview.profiles.reviewTitle", {
					name: review?.name ?? "",
					version: review?.version ?? "",
				})}
			>
				<div className="flex flex-col gap-2 text-sc-sm text-(--sc-text-secondary)" data-preview-extension-review>
					<div>{t("panel.preview.profiles.reviewProfile", { profile: reviewedProfile })}</div>
					{review && review.permissions.length > 0 ? (
						<>
							<div>{t("panel.preview.profiles.permissions")}</div>
							<ul className="list-disc ps-5 font-mono text-sc-xs break-all">
								{review.permissions.map(permission => (
									<li key={permission}>{permission}</li>
								))}
							</ul>
						</>
					) : (
						<div>{t("panel.preview.profiles.noPermissions")}</div>
					)}
					{review && review.dangerous.length > 0 && (
						<>
							<div className="text-(--sc-warning)">
								{t("panel.preview.profiles.dangerous", { list: review.dangerous.join(", ") })}
							</div>
							<label data-check-label className="flex items-center gap-2" htmlFor={consentId}>
								<Checkbox
									checked={consent}
									id={consentId}
									onChange={event => setConsent(event.target.checked)}
								/>
								{t("panel.preview.profiles.consent")}
							</label>
						</>
					)}
				</div>
			</Modal>
		</>
	);
}
