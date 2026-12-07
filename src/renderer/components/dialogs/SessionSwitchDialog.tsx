/** Shown when opening another session while the current tab is streaming or compacting. */

import { useState } from "react";
import { switchSessionNow } from "../../hooks/use-session-switch";
import { useT } from "../../lib/i18n";
import { sessionDisplayTitle } from "../../lib/session-title";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Modal } from "../common";

export function SessionSwitchDialog() {
	const t = useT();
	const session = useUiStore(s => s.sessionSwitchPrompt);
	const close = useUiStore(s => s.closeSessionSwitch);
	const [busy, setBusy] = useState<"new-tab" | "new-window" | "switch" | null>(null);

	const dismiss = () => {
		setBusy(null);
		close();
	};

	const run = async (kind: "new-tab" | "new-window" | "switch", action: () => Promise<boolean>) => {
		if (!session) return;
		setBusy(kind);
		try {
			if (await action()) dismiss();
		} finally {
			setBusy(null);
		}
	};

	return (
		<Modal
			footer={
				<>
					<Button disabled={busy !== null} onClick={dismiss} variant="ghost">
						{t("common.cancel")}
					</Button>
					<Button
						disabled={busy !== null}
						loading={busy === "switch"}
						onClick={() => void run("switch", () => switchSessionNow(session!))}
						variant="danger"
					>
						{t("sessionSwitch.switchAnyway")}
					</Button>
					<Button
						disabled={busy !== null}
						loading={busy === "new-window"}
						onClick={() =>
							void run("new-window", async () => {
								const ok = await window.omp.sessions.openInNewWindow({
									sessionPath: session!.path,
									cwd: session!.cwd,
								});
								if (!ok) toast({ variant: "error", message: t("sidebar.openFailed") });
								return ok;
							})
						}
						variant="secondary"
					>
						{t("sessionSwitch.openNewWindow")}
					</Button>
					<Button
						disabled={busy !== null}
						loading={busy === "new-tab"}
						onClick={() =>
							void run("new-tab", async () =>
								Boolean(
									await useTabsStore.getState().openTab({ cwd: session!.cwd, sessionPath: session!.path }),
								),
							)
						}
						variant="primary"
					>
						{t("sessionSwitch.openNewTab")}
					</Button>
				</>
			}
			onClose={dismiss}
			open={session !== null}
			size="sm"
			title={t("sessionSwitch.title")}
		>
			<p className="text-sc-md leading-relaxed break-words text-(--sc-text-secondary)">
				{t("sessionSwitch.body", { name: session ? sessionDisplayTitle(session, session.id) : "" })}
			</p>
		</Modal>
	);
}
