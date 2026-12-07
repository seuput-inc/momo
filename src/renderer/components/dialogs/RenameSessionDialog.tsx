/** Rename session dialog: updates the session name via rpc.setSessionName or auto-title. */

import { useEffect, useId, useRef, useState } from "react";
import { useAutoTitle } from "../../hooks/use-auto-title";
import { useBotHomeName } from "../../hooks/use-bot-home-name";
import { useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { useUiStore } from "../../stores/ui";
import { AutoTitleButton, Input, Modal } from "../common";
import { DialogFooterActions, requireRpc, useBusyAction } from "./picker-shell";

export function RenameSessionDialog() {
	const tabRpc = useTabRpc();
	const t = useT();
	const formId = useId();
	const open = useUiStore(s => s.renameDialogOpen);
	const close = useUiStore(s => s.closeRenameDialog);
	const sessionName = useSessionStore(s => s.sessionName);
	const sidecarReady = useSessionStore(s => s.status) === "ready";
	const [name, setName] = useState("");
	const { busy: saving, setBusy: setSaving, run } = useBusyAction();
	const inputRef = useRef<HTMLInputElement>(null);
	const home = useBotHomeName();
	const autoTitle = useAutoTitle(tabRpc.regenerateSessionTitle);

	// biome-ignore lint/correctness/useExhaustiveDependencies: reset input on open.
	useEffect(() => {
		if (!open) return;
		if (home) return close();
		setName(sessionName ?? "");
		setSaving(false);
		requestAnimationFrame(() => {
			inputRef.current?.focus();
			inputRef.current?.select();
		});
	}, [open, sessionName, home, close]);

	const submit = () => {
		const trimmed = name.trim();
		if (!sidecarReady || !trimmed) return;
		void run(t("rename.failed"), async () => {
			requireRpc(await tabRpc.setSessionName(trimmed));
			useSessionStore.setState({ sessionName: trimmed });
			close();
		});
	};

	const regenerate = async () => {
		const title = await autoTitle.run();
		if (!title) return;
		setName(title);
		useSessionStore.setState({ sessionName: title });
		close();
	};

	const notConnected = sidecarReady ? undefined : t("sidecar.notResponding");

	return (
		<Modal
			footer={
				<DialogFooterActions
					onCancel={close}
					submitLabel={t("rename.submit")}
					submitProps={{
						type: "submit",
						form: formId,
						disabled: name.trim().length === 0 || !sidecarReady,
						disabledReason: notConnected,
						loading: saving,
					}}
				/>
			}
			onClose={close}
			open={open && !home}
			size="sm"
			title={t("rename.title")}
		>
			<form
				className="flex flex-col gap-3"
				id={formId}
				onSubmit={e => {
					e.preventDefault();
					submit();
				}}
			>
				<Input
					autoFocus
					error={autoTitle.error ?? undefined}
					label={t("rename.label")}
					maxLength={120}
					onChange={e => {
						setName(e.target.value);
						autoTitle.clearError();
					}}
					placeholder={t("rename.placeholder")}
					readOnly={autoTitle.pending}
					ref={inputRef}
					trailing={
						<AutoTitleButton
							onClick={() => void regenerate()}
							pending={autoTitle.pending}
							unavailableReason={notConnected}
						/>
					}
					value={name}
				/>
			</form>
		</Modal>
	);
}
