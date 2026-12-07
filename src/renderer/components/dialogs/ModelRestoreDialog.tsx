/** Shown when switching to a session whose saved model can no longer be restored. */

import { switchSessionNow } from "../../hooks/use-session-switch";
import { useT } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { useUiStore } from "../../stores/ui";
import { Modal } from "../common";
import { DialogFooterActions, useBusyAction } from "./picker-shell";

export function ModelRestoreDialog() {
	const t = useT();
	const prompt = useUiStore(s => s.modelRestorePrompt);
	const close = useUiStore(s => s.closeModelRestore);
	const current = useModelStore(s => s.model);
	const { busy, run } = useBusyAction();
	const currentLabel = current ? (current.name ?? `${current.provider}/${current.id}`) : null;

	const openWithCurrent = () =>
		prompt &&
		current &&
		void run(null, async () => {
			if (await switchSessionNow(prompt.session, { provider: current.provider, modelId: current.id })) close();
		});

	return (
		<Modal
			footer={
				<DialogFooterActions
					cancelProps={{ autoFocus: true }}
					onCancel={close}
					size="sm"
					submitLabel={currentLabel ? t("modelRestore.openWith", { model: currentLabel }) : undefined}
					submitProps={{ disabled: busy, loading: busy, onClick: openWithCurrent }}
				/>
			}
			onClose={close}
			open={prompt !== null}
			size="sm"
			title={t("modelRestore.title")}
		>
			<div className="space-y-2 text-sc-md leading-relaxed break-words text-(--sc-text-secondary)">
				<p>{t("modelRestore.message", { model: prompt?.missingModel ?? "" })}</p>
				<p className="text-sc-sm">
					{currentLabel ? t("modelRestore.offer", { model: currentLabel }) : t("modelRestore.noCurrent")}
				</p>
			</div>
		</Modal>
	);
}
