/** The Preview's opt-in persistent profiles and their extensions. Loaded lazily when opened. */
import { KeyRound, Plus, Puzzle, Trash2, UserRound } from "lucide-react";
import { type FormEvent, useId, useRef, useState } from "react";
import type { PreviewApi, PreviewVaultEntry, PreviewVaultRequest } from "../../../shared/preview";
import {
	PREVIEW_PROFILE_LIMIT,
	type PreviewExtensionReview,
	type PreviewProfile,
	type PreviewProfilesRequest,
	previewProfileName,
} from "../../../shared/preview-profiles";
import { useT } from "../../lib/i18n";
import { toastError } from "../../stores/toast";
import { AsyncSection, Badge, Button, Card, Checkbox, ConfirmDialog, Input, Modal, SegmentedChoice } from "../common";
import { causeMessage, useDialogData } from "./panel-hooks";

export interface PreviewProfilesDialogProps {
	open: boolean;
	onClose: () => void;
	onOpenTab?: (profile: string | null) => void;
}

const CARD = "rounded-(--sc-radius-md) border border-(--sc-line) p-2";
const profilesApi = <T = PreviewProfile[]>(request: PreviewProfilesRequest) =>
	window.omp.preview.profiles(request) as Promise<T>;

export default function PreviewProfilesDialog({ open, onClose, onOpenTab }: PreviewProfilesDialogProps) {
	const t = useT();
	const tp = (k: string, p?: Record<string, string | number>) => t(`panel.preview.profiles.${k}`, p);
	const nameId = useId();
	const consentId = useId();
	const {
		data: profiles,
		setData: setProfiles,
		error,
		load,
	} = useDialogData(open, () => profilesApi({ action: "list" }));
	const [name, setName] = useState("");
	const [busy, setBusy] = useState(false);
	const [deleting, setDeleting] = useState<PreviewProfile | null>(null);
	const [review, setReview] = useState<PreviewExtensionReview | null>(null);
	const [consent, setConsent] = useState(false);
	const [passwords, setPasswords] = useState(false);
	const vault = window.omp.preview.vault;

	const run = async <T = PreviewProfile[]>(request: PreviewProfilesRequest, then?: (value: T) => void) => {
		setBusy(true);
		try {
			const value = await profilesApi<T>(request);
			if (Array.isArray(value)) setProfiles(value as PreviewProfile[]);
			then?.(value);
		} catch (reason) {
			toastError({ title: tp("failed"), error: reason });
		} finally {
			setBusy(false);
		}
	};

	const valid = previewProfileName(name);
	const create = (e: FormEvent) => {
		e.preventDefault();
		if (valid) void run({ action: "create", name: valid }, () => setName(""));
	};
	const closeReview = (keep: boolean) => {
		if (!review) return;
		const { profile, token, dangerous } = review;
		setReview(null);
		void run(
			keep
				? { action: "addExtension", profile, token, consent: dangerous.length > 0 && consent }
				: { action: "discardExtension", profile, token },
		);
	};
	const reviewedProfile = profiles?.find(p => p.id === review?.profile)?.name ?? "";
	if (open && passwords && vault) return <PreviewPasswords onClose={() => setPasswords(false)} vault={vault} />;

	return (
		<>
			<Modal onClose={onClose} open={open && !deleting && !review} size="md" title={tp("title")}>
				<div className="flex flex-col gap-3" data-preview-profiles>
					<div className={`flex min-w-0 items-center gap-2 ${CARD}`}>
						<div className="min-w-0 flex-1">
							<div className="text-sc-sm font-medium text-(--sc-text)">{tp("temporary")}</div>
							<div className="text-sc-xs text-(--sc-text-muted)">{tp("temporaryDesc")}</div>
						</div>
						{onOpenTab && (
							<Button onClick={() => onOpenTab(null)} size="sm" variant="secondary">
								{tp("openTab")}
							</Button>
						)}
					</div>
					<AsyncSection
						empty={profiles?.length === 0}
						emptyLabel={tp("none")}
						error={error ? causeMessage(error) : null}
						hasData={profiles !== null}
						loading={profiles === null && !error}
						onRetry={() => void load()}
					>
						<ul className="flex flex-col gap-2">
							{profiles?.map(p => (
								<li className={`flex flex-col gap-2 ${CARD}`} data-preview-profile={p.id} key={p.id}>
									<div className="flex min-w-0 items-center gap-2">
										<UserRound aria-hidden className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
										<span className="min-w-0 flex-1 truncate text-sc-sm font-medium text-(--sc-text)">
											{p.name}
										</span>
										<Badge size="xs" variant="accent">
											{tp("persistent")}
										</Badge>
										{onOpenTab && !p.deleting && (
											<Button onClick={() => onOpenTab(p.id)} size="sm" variant="secondary">
												{tp("openTab")}
											</Button>
										)}
										<Button
											disabled={busy}
											icon={<Trash2 />}
											onClick={() => setDeleting(p)}
											size="sm"
											variant="danger-soft"
										>
											{tp("delete")}
										</Button>
									</div>
									{p.deleting && <div className="text-sc-xs text-(--sc-warning)">{tp("deleting")}</div>}
									<div className="flex flex-col gap-1 ps-6">
										<div className="text-sc-xs font-medium text-(--sc-text-secondary)">
											{tp("extensions")}
										</div>
										{p.extensions.length === 0 ? (
											<div className="text-sc-xs text-(--sc-text-muted)">{tp("noExtensions")}</div>
										) : (
											<ul className="flex flex-col gap-1">
												{p.extensions.map(ext => (
													<li
														className="flex min-w-0 items-center gap-2"
														data-preview-extension={ext.key}
														key={ext.key}
													>
														<Puzzle
															aria-hidden
															className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)"
														/>
														<span className="min-w-0 flex-1 truncate text-sc-xs text-(--sc-text)">
															{ext.name} {ext.version}
														</span>
														<Button
															disabled={busy}
															onClick={() =>
																void run({ action: "revokeExtension", profile: p.id, key: ext.key })
															}
															size="sm"
															variant="ghost"
														>
															{tp("revoke")}
														</Button>
													</li>
												))}
											</ul>
										)}
										{!p.deleting && (
											<div>
												<Button
													disabled={busy}
													icon={<Plus />}
													onClick={() =>
														void run<PreviewExtensionReview | null>(
															{ action: "pickExtension", profile: p.id },
															picked => {
																setConsent(false);
																setReview(picked);
															},
														)
													}
													size="sm"
													variant="ghost"
												>
													{tp("addExtension")}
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
							label={tp("name")}
							maxLength={60}
							onChange={e => setName(e.target.value)}
							value={name}
						/>
						<Button
							disabled={busy || !valid || (profiles?.length ?? 0) >= PREVIEW_PROFILE_LIMIT}
							type="submit"
							variant="primary"
						>
							{tp("create")}
						</Button>
					</form>
					{vault && (
						<Button disabled={busy} icon={<KeyRound />} onClick={() => setPasswords(true)} variant="secondary">
							{t("panel.preview.vault.manage")}
						</Button>
					)}
				</div>
			</Modal>
			<ConfirmDialog
				busy={busy}
				consequence={tp("deleteMessage")}
				onCancel={busy ? null : () => setDeleting(null)}
				onConfirm={() => deleting && void run({ action: "delete", id: deleting.id }, () => setDeleting(null))}
				open={open && deleting !== null}
				title={tp("deleteTitle", { name: deleting?.name ?? "" })}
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
							{tp("add")}
						</Button>
					</>
				}
				onClose={() => closeReview(false)}
				open={open && review !== null}
				size="sm"
				title={tp("reviewTitle", { name: review?.name ?? "", version: review?.version ?? "" })}
			>
				<div className="flex flex-col gap-2 text-sc-sm text-(--sc-text-secondary)" data-preview-extension-review>
					<div>{tp("reviewProfile", { profile: reviewedProfile })}</div>
					{review && review.permissions.length > 0 ? (
						<>
							<div>{tp("permissions")}</div>
							<ul className="list-disc ps-5 font-mono text-sc-xs break-all">
								{review.permissions.map(perm => (
									<li key={perm}>{perm}</li>
								))}
							</ul>
						</>
					) : (
						<div>{tp("noPermissions")}</div>
					)}
					{review && review.dangerous.length > 0 && (
						<>
							<div className="text-(--sc-warning)">{tp("dangerous", { list: review.dangerous.join(", ") })}</div>
							<label className="flex items-center gap-2" data-check-label htmlFor={consentId}>
								<Checkbox checked={consent} id={consentId} onChange={e => setConsent(e.target.checked)} />
								{tp("consent")}
							</label>
						</>
					)}
				</div>
			</Modal>
		</>
	);
}

/** Mounted only when the person opens the local vault. No snapshot cache, shared profile actions or raw errors. */
function PreviewPasswords({ vault, onClose }: { vault: NonNullable<PreviewApi["vault"]>; onClose: () => void }) {
	const t = useT();
	const { data, setData, error, load } = useDialogData(true, () =>
		vault({ action: "vaultList" }).catch(() => {
			throw new Error("vault");
		}),
	);
	const [removing, setRemoving] = useState<PreviewVaultEntry | null>(null);
	const [busy, setBusy] = useState(false);
	const [failure, setFailure] = useState("");
	const [mode, setMode] = useState<"direct" | "iframe" | "sso">("direct");
	const start = useRef<HTMLInputElement>(null);
	const url = useRef<HTMLInputElement>(null);
	const account = useRef<HTMLInputElement>(null);
	const field = useRef<HTMLInputElement>(null);
	const password = useRef<HTMLInputElement>(null);

	const update = async (request: Exclude<PreviewVaultRequest, { action: "vaultList" }>) => {
		setFailure("");
		setBusy(true);
		try {
			setData(await vault(request));
			if (request.action === "vaultSave") {
				setMode("direct");
				for (const input of [url, account, field]) if (input.current) input.current.value = "";
			}
		} catch {
			setFailure(
				t(request.action === "vaultSave" ? "panel.preview.vault.saveFailed" : "panel.preview.vault.removeFailed"),
			);
		} finally {
			setBusy(false);
			setRemoving(null);
		}
	};
	const save = (event: FormEvent) => {
		event.preventDefault();
		if (busy || !url.current || !account.current || !field.current || !password.current) return;
		// Keep the password out of React state and clear the field before crossing the native boundary.
		const secret = password.current.value;
		password.current.value = "";
		void update({
			action: "vaultSave",
			...(mode === "direct" ? {} : { route: { mode, start: start.current?.value.trim() ?? "" } }),
			url: url.current.value.trim(),
			account: account.current.value.trim(),
			field: field.current.value,
			secret,
		});
	};

	if (removing)
		return (
			<ConfirmDialog
				busy={busy}
				consequence={t("panel.preview.vault.removeMessage", { url: removing.url, field: removing.field })}
				onCancel={busy ? null : () => setRemoving(null)}
				onConfirm={() => void update({ action: "vaultRemove", id: removing.id })}
				open
				title={t("panel.preview.vault.removeTitle", { account: removing.account })}
			/>
		);

	return (
		<Modal onClose={onClose} open size="md" title={t("panel.preview.vault.title")}>
			<div className="flex flex-col gap-3">
				<p className="text-sc-sm text-(--sc-text-secondary)">{t("panel.preview.vault.description")}</p>
				<AsyncSection
					className="py-2"
					error={error ? t("panel.preview.vault.loadFailed") : null}
					errorDescription={t("panel.preview.vault.loadFailed")}
					hasData={data !== null}
					loading={!error && !data}
					onRetry={() => void load()}
				>
					{data && data.length > 0 && (
						<Card as="ul" className="divide-y divide-(--sc-line)" padding="none">
							{data.map(entry => (
								<li className="flex items-center gap-2 px-3 py-2" key={entry.id}>
									<div className="min-w-0 flex-1 break-all">
										<div className="text-sc-sm font-medium text-(--sc-text)">{entry.account}</div>
										<div className="text-sc-xs text-(--sc-text-secondary)">
											{entry.route && (
												<>
													{entry.route.start} →{" "}
													{t(
														entry.route.mode === "iframe"
															? "panel.preview.vault.iframe"
															: "panel.preview.vault.sso",
													)}{" "}
													·{" "}
												</>
											)}
											{entry.url} · {entry.field}
										</div>
									</div>
									<Button disabled={busy} onClick={() => setRemoving(entry)} size="sm" variant="danger-soft">
										{t("panel.preview.vault.revoke")}
									</Button>
								</li>
							))}
						</Card>
					)}
				</AsyncSection>
				{failure && (
					<p className="text-sc-sm text-(--sc-danger)" role="alert">
						{failure}
					</p>
				)}
				<form autoComplete="off" className="flex flex-col gap-3" data-preview-vault onSubmit={save}>
					<SegmentedChoice
						aria-label={t("panel.preview.vault.mode")}
						value={mode}
						onChange={setMode}
						optionAttr="data-vault-mode"
						disabled={busy}
						options={[
							{ value: "direct", label: t("panel.preview.vault.direct") },
							{ value: "iframe", label: t("panel.preview.vault.iframe") },
							{ value: "sso", label: t("panel.preview.vault.sso") },
						]}
					/>
					{mode !== "direct" && (
						<Input
							data-vault-start="true"
							disabled={busy}
							label={t("panel.preview.vault.start")}
							ref={start}
							required
							spellCheck={false}
							type="url"
						/>
					)}
					<Input
						disabled={busy}
						label={t("panel.preview.vault.url")}
						placeholder="https://example.org/login"
						ref={url}
						required
						spellCheck={false}
						type="url"
					/>
					<div className="grid grid-cols-2 gap-3">
						<Input disabled={busy} label={t("panel.preview.vault.account")} ref={account} required />
						<Input
							disabled={busy}
							label={t("panel.preview.vault.field")}
							mono
							placeholder="password"
							ref={field}
							required
							spellCheck={false}
						/>
					</div>
					<Input
						autoComplete="new-password"
						className="[&::-ms-reveal]:hidden"
						disabled={busy}
						label={t("panel.preview.vault.password")}
						ref={password}
						required
						spellCheck={false}
						type="password"
					/>
					<div className="flex justify-end">
						<Button disabled={busy || !data} type="submit" variant="primary">
							{t("common.save")}
						</Button>
					</div>
				</form>
			</div>
		</Modal>
	);
}
