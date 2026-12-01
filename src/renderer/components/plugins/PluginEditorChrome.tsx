/**
 * What the Files viewer shows around a plugin editor when Momo's own view has the file: the unsaved text a plugin
 * editor left (its editor was turned off, removed, declined or held by an update; the person chose Momo's view), with
 * Save and Discard, and the way back to an approved editor. Small and eager: the frame itself is its own chunk.
 */
import { Save, Trash2 } from "lucide-react";
import { useState } from "react";
import type { PluginUiContribution } from "../../../shared/plugin-ui";
import { useT } from "../../lib/i18n";
import {
	type PluginEditorDraft,
	pluginDraftKey,
	savePluginDraft,
	settlePluginDraft,
	usePluginUiStore,
} from "../../stores/plugin-ui";
import { toastError } from "../../stores/toast";
import { Banner, Button } from "../common";

export function PluginDraftNotice({
	draft,
	path,
	tabId,
	onSaved,
}: {
	draft: PluginEditorDraft;
	path: string;
	tabId: string | undefined;
	/** The text is on disk: the view under the notice reads the file again. */
	onSaved: () => void;
}) {
	const t = useT();
	const [saving, setSaving] = useState(false);
	const [conflict, setConflict] = useState(false);
	const key = pluginDraftKey(tabId, path);
	const save = async (force: boolean) => {
		setSaving(true);
		const result = await savePluginDraft(path, tabId, draft, force);
		setSaving(false);
		if (result.ok) {
			settlePluginDraft(key, draft, result.mtimeMs);
			setConflict(false);
			onSaved();
		} else if (result.conflict) setConflict(true);
		else toastError({ title: t("fileViewer.saveFailed"), error: result.error });
	};
	return (
		<Banner
			actions={
				<>
					<Button
						disabled={saving}
						icon={<Save />}
						loading={saving}
						onClick={() => void save(conflict)}
						size="sm"
						variant="primary"
					>
						{conflict ? t("fileViewer.overwrite") : t("fileViewer.save")}
					</Button>
					<Button
						disabled={saving}
						icon={<Trash2 />}
						onClick={() => usePluginUiStore.getState().setDraft(key, null)}
						size="sm"
					>
						{t("fileViewer.discard")}
					</Button>
				</>
			}
			data-plugin-draft=""
			live
			variant="warning"
		>
			{conflict ? t("pluginUi.draft.conflict") : t("pluginUi.draft.kept", { title: draft.title })}
		</Banner>
	);
}

/** The file is shown by Momo's own view although an approved plugin editor opens it: one button back to it. */
export function PluginEditorChoice({ contribution, path }: { contribution: PluginUiContribution; path: string }) {
	const t = useT();
	return (
		<div className="flex items-center gap-2 text-sc-xs text-(--sc-text-muted)" data-plugin-choice="">
			<span className="me-auto">{t("pluginUi.editor.builtInShown")}</span>
			<Button onClick={() => usePluginUiStore.getState().setBuiltIn(path, false)} size="sm" variant="ghost">
				{t("pluginUi.editor.openWith", { title: contribution.title })}
			</Button>
		</div>
	);
}
