import { CheckCircle2, KeyRound, Mail, MoreHorizontal, Pencil, PlugZap, Plus, Trash2, XCircle } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import {
	MAIL_DEFAULT_MAILBOX,
	MAIL_DEFAULT_PORT,
	type MailAccount,
	type MailAccountDraft,
	type MailAccountsRequest,
	type MailAccountTest,
	mailAccountProblem,
} from "../../../shared/mail-accounts";
import { useT } from "../../lib/i18n";
import { useMailReentryStore } from "../../stores/mail-reentry";
import { toastError } from "../../stores/toast";
import { Button, ConfirmDialog, Input, ListRow, MenuButton, SkeletonRows, Spinner } from "../common";
import { SettingInfo } from "../common/SettingInfo";
import { SettingsSection } from "./SettingsLayout";
import { FormModal, SettingsLoadGate, useAsyncAction, useConfirm } from "./shared";

type RowTest = "testing" | MailAccountTest;
type MailForm = { label: string; host: string; port: string; username: string; mailbox: string; password: string };

const initialForm = (account: MailAccount | null): MailForm => ({
	label: account?.label ?? "",
	host: account?.host ?? "",
	port: String(account?.port ?? MAIL_DEFAULT_PORT),
	username: account?.username ?? "",
	mailbox: account?.mailbox ?? MAIL_DEFAULT_MAILBOX,
	password: "",
});

function MailAccountDialog(p: {
	open: boolean;
	account: MailAccount | null;
	onClose: () => void;
	onSave: (draft: MailAccountDraft) => Promise<boolean>;
}) {
	const t = useT();
	const [form, setForm] = useState<MailForm>(() => initialForm(p.account));
	const [touched, setTouched] = useState(false);
	const saveAction = useAsyncAction();
	useEffect(() => {
		if (!p.open) return;
		setForm(initialForm(p.account));
		setTouched(false);
	}, [p.open, p.account]);

	const set = <K extends keyof MailForm>(key: K, value: MailForm[K]) => setForm(prev => ({ ...prev, [key]: value }));
	const keepsPassword = p.account?.hasPassword === true;
	const draft: MailAccountDraft = {
		label: form.label.trim(),
		host: form.host.trim(),
		port: form.port.trim() === "" ? Number.NaN : Number(form.port),
		username: form.username.trim(),
		mailbox: form.mailbox.trim(),
		...(form.password ? { password: form.password } : {}),
	};
	const problem = mailAccountProblem(draft, keepsPassword);
	const errorFor = (field: NonNullable<typeof problem>) =>
		touched && problem === field ? t(`mail.problem.${field}`) : undefined;

	return (
		<FormModal
			formClassName="flex flex-col gap-4"
			formProps={{ "data-mail-account-form": true }}
			onClose={p.onClose}
			onSubmit={async () => {
				setTouched(true);
				if (!problem) await saveAction.run(() => p.onSave(draft));
			}}
			open={p.open}
			saving={saveAction.busy}
			size="sm"
			submitLabel={t(p.account ? "mail.save" : "mail.create")}
			title={t(p.account ? "mail.dialog.edit" : "mail.dialog.new")}
		>
			<Input
				autoFocus
				error={errorFor("label")}
				label={t("mail.field.label")}
				maxLength={60}
				onChange={e => set("label", e.target.value)}
				placeholder={t("mail.field.labelPlaceholder")}
				value={form.label}
			/>
			<div className="grid grid-cols-[minmax(0,1fr)_6rem] items-start gap-3">
				<Input
					autoCapitalize="off"
					autoCorrect="off"
					error={errorFor("host")}
					label={t("mail.field.host")}
					mono
					onChange={e => set("host", e.target.value)}
					placeholder="imap.example.com"
					spellCheck={false}
					value={form.host}
				/>
				<Input
					error={errorFor("port")}
					label={t("mail.field.port")}
					max={65_535}
					min={1}
					onChange={e => set("port", e.target.value)}
					type="number"
					value={form.port}
				/>
			</div>
			<Input
				autoCapitalize="off"
				autoComplete="off"
				autoCorrect="off"
				error={errorFor("username")}
				label={t("mail.field.username")}
				onChange={e => set("username", e.target.value)}
				spellCheck={false}
				value={form.username}
			/>
			<Input
				autoComplete="new-password"
				error={errorFor("password")}
				hint={keepsPassword ? t("mail.field.passwordKeep") : undefined}
				label={t("mail.field.password")}
				maxLength={1000}
				onChange={e => set("password", e.target.value)}
				type="password"
				value={form.password}
			/>
			<Input
				autoCapitalize="off"
				autoComplete="off"
				error={errorFor("mailbox")}
				label={t("mail.field.mailbox")}
				mono
				onChange={e => set("mailbox", e.target.value)}
				spellCheck={false}
				value={form.mailbox}
			/>
		</FormModal>
	);
}

export function MailAccounts({ device }: { device: string | undefined }) {
	return device === undefined ? <LocalMailAccounts /> : <HostMailAccounts device={device} key={device} />;
}

/** A paired host's mailboxes, which its email routines name: listed here, their passwords entered in its own window. */
function HostMailAccounts({ device }: { device: string }) {
	const t = useT();
	const [accounts, setAccounts] = useState<MailAccount[]>([]);
	useEffect(() => {
		let live = true;
		// An older host does not list them; the line below still says where they are set.
		void window.omp
			.accountTarget?.(device)
			.serviceAccounts?.mail()
			.then(listed => {
				if (live) setAccounts(listed.accounts);
			})
			.catch(() => {});
		return () => {
			live = false;
		};
	}, [device]);
	return (
		<SettingsSection id="settings-mail-accounts" title={t("mail.title")}>
			{accounts.map(account => (
				<ListRow
					key={account.id}
					leading={<Mail aria-hidden className="size-(--sc-icon-md) text-(--sc-text-muted)" />}
					rowProps={{ "data-mail-account": account.id }}
					secondary={`${account.username} @ ${account.host} · ${account.mailbox}`}
					title={account.label}
				/>
			))}
			<p className="text-sc-md text-(--sc-text-muted)" data-mail-elsewhere>
				{t("mail.elsewhere")}
			</p>
		</SettingsSection>
	);
}

function LocalMailAccounts() {
	const t = useT();
	const [accounts, setAccounts] = useState<MailAccount[] | null>(null);
	const [loadError, setLoadError] = useState<unknown>(null);
	const [editing, setEditing] = useState<{ account: MailAccount | null } | null>(null);
	const removeConfirm = useConfirm<MailAccount>();
	const [tests, setTests] = useState<Record<string, RowTest>>({});

	const load = useCallback(async () => {
		setLoadError(null);
		try {
			const listed = (await window.omp.mailAccounts.command({ action: "list" })).accounts;
			setAccounts(listed);
			useMailReentryStore.getState().adopt(listed);
		} catch (error) {
			setLoadError(error);
		}
	}, []);
	useEffect(() => {
		void load();
	}, [load]);
	// The notice's action leads here: the account's edit dialog opens on its password field.
	const editRequest = useMailReentryStore(state => state.editRequest);
	useEffect(() => {
		if (editRequest === null || accounts === null) return;
		const wanted = accounts.find(account => account.id === editRequest);
		useMailReentryStore.getState().clearEditRequest();
		if (wanted) setEditing({ account: wanted });
	}, [editRequest, accounts]);

	const send = async (request: Exclude<MailAccountsRequest, { action: "test" }>): Promise<boolean> => {
		try {
			const answered = (await window.omp.mailAccounts.command(request)).accounts;
			setAccounts(answered);
			useMailReentryStore.getState().adopt(answered);
			return true;
		} catch (error) {
			toastError({ title: t("mail.actionFailed"), error });
			return false;
		}
	};
	const save = async (draft: MailAccountDraft): Promise<boolean> => {
		const id = editing?.account?.id;
		const saved = await send(id ? { action: "save", id, draft } : { action: "save", draft });
		if (saved) {
			if (id) setTests(({ [id]: _stale, ...rest }) => rest);
			setEditing(null);
		}
		return saved;
	};
	const test = async (id: string) => {
		setTests(current => ({ ...current, [id]: "testing" }));
		let result: MailAccountTest;
		try {
			result = await window.omp.mailAccounts.test(id);
		} catch (error) {
			result = { ok: false, error: error instanceof Error ? error.message : String(error) };
		}
		setTests(current => ({ ...current, [id]: result }));
	};

	if (!accounts) {
		return (
			<SettingsSection id="settings-mail-accounts" title={t("mail.title")}>
				<SettingsLoadGate
					error={loadError}
					errorTitle={t("mail.loadFailed")}
					loadingFallback={<SkeletonRows label={t("mail.loading")} widths={[58, 44]} />}
					onRetry={() => void load()}
					ready={false}
					retryVariant={undefined}
				>
					{null}
				</SettingsLoadGate>
			</SettingsSection>
		);
	}

	return (
		<>
			<SettingsSection
				actions={
					<Button
						data-mail-account-new
						icon={<Plus />}
						onClick={() => setEditing({ account: null })}
						size="sm"
						variant="secondary"
					>
						{t("mail.add")}
					</Button>
				}
				badge={<SettingInfo text={t("mail.note")} />}
				id="settings-mail-accounts"
				title={t("mail.title")}
			>
				{accounts.length === 0 ? (
					<p className="py-1 text-sc-sm text-(--sc-text-muted)" data-mail-empty>
						{t("mail.empty")}
					</p>
				) : (
					<ul className="flex flex-col divide-y divide-(--sc-line)" data-mail-accounts>
						{accounts.map(account => {
							const result = tests[account.id];
							return (
								<li className="flex items-center gap-2 py-1.5" data-mail-account={account.id} key={account.id}>
									<Mail aria-hidden className="size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)" />
									<div className="flex min-w-0 flex-1 flex-col">
										<span className="truncate text-sc-md font-medium text-(--sc-text)">{account.label}</span>
										<span
											className="truncate text-sc-xs text-(--sc-text-muted)"
											title={`${account.username} @ ${account.host}:${account.port}`}
										>
											{account.username} @ {account.host} · {account.mailbox}
										</span>
										{account.needsReentry && (
											<span
												className="flex min-w-0 items-start gap-1 text-sc-md break-words text-(--sc-warning)"
												data-mail-needs-reentry
											>
												<KeyRound aria-hidden className="mt-px size-(--sc-icon-sm) shrink-0" />
												<span className="min-w-0">{t("mail.needsReentry")}</span>
											</span>
										)}
										{result && result !== "testing" && (
											<span
												className={`flex min-w-0 items-start gap-1 text-sc-xs break-words ${result.ok ? "text-(--sc-success)" : "text-(--sc-danger)"}`}
												data-mail-test-result
												role="status"
											>
												{result.ok ? (
													<CheckCircle2 aria-hidden className="mt-px size-(--sc-icon-sm) shrink-0" />
												) : (
													<XCircle aria-hidden className="mt-px size-(--sc-icon-sm) shrink-0" />
												)}
												<span className="min-w-0">
													{result.ok
														? t(result.messages === 1 ? "mail.test.okOne" : "mail.test.ok", {
																count: result.messages,
															})
														: result.error}
												</span>
											</span>
										)}
									</div>
									<div className="flex shrink-0 items-center gap-0.5">
										{result === "testing" && <Spinner label={t("mail.test")} size="sm" spin />}
										<MenuButton
											align="end"
											icon={<MoreHorizontal />}
											items={[
												{
													id: "test",
													label: t("mail.test"),
													icon: PlugZap,
													disabled: result === "testing",
													onSelect: () => void test(account.id),
												},
												{
													id: "edit",
													label: t("mail.edit"),
													icon: Pencil,
													onSelect: () => setEditing({ account }),
												},
												{
													id: "remove",
													label: t("mail.remove"),
													icon: Trash2,
													danger: true,
													onSelect: () => removeConfirm.ask(account),
												},
											]}
											label={t("mail.menu", { name: account.label })}
											size="sm"
										/>
									</div>
								</li>
							);
						})}
					</ul>
				)}
			</SettingsSection>

			<MailAccountDialog
				account={editing?.account ?? null}
				onClose={() => setEditing(null)}
				onSave={save}
				open={editing !== null}
			/>
			<ConfirmDialog
				confirmLabel={t("mail.remove")}
				consequence={t("mail.removeMessage", { name: removeConfirm.target?.label ?? "" })}
				onCancel={removeConfirm.cancel}
				onConfirm={() => removeConfirm.confirm(target => send({ action: "remove", id: target.id }))}
				open={removeConfirm.target !== null}
				title={t("mail.removeTitle")}
			/>
		</>
	);
}
