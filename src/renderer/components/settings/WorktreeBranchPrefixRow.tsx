import { useEffect, useId, useState } from "react";
import {
	GUI_WORKTREE_BRANCH_PREFIX,
	WORKTREE_BRANCH_PREFIX_MAX,
	WORKTREE_BRANCH_PREFIX_PREF,
	worktreeBranchPrefix,
} from "../../../shared/worktree-branch";
import { useT } from "../../lib/i18n";
import { SettingsInputRow } from "./SettingsLayout";
import { onDraftKeyDown, usePreference } from "./shared";

export function WorktreeBranchPrefixRow() {
	const t = useT();
	const id = useId();
	const [saved, setSaved] = usePreference<string>(WORKTREE_BRANCH_PREFIX_PREF, {
		parse: stored => worktreeBranchPrefix(stored) ?? "",
		fallback: "",
	});
	const [draft, setDraft] = useState(saved);
	useEffect(() => setDraft(saved), [saved]);
	const trimmed = draft.trim();
	const valid = trimmed === "" || worktreeBranchPrefix(trimmed) !== null;
	const commit = () => {
		if (!valid || trimmed === saved) return;
		setSaved(trimmed);
		setDraft(trimmed);
	};
	const examplePrefix = valid && trimmed ? trimmed : GUI_WORKTREE_BRANCH_PREFIX;
	const example = t("settings.worktreeBranchPrefix.example", { branch: `${examplePrefix}fix-login` });
	return (
		<SettingsInputRow
			footer={
				<span className="sr-only" id={`${id}-example`}>
					{example}
				</span>
			}
			id="setting-gui-worktreeBranchPrefix"
			input={{
				"aria-describedby": `${id}-example`,
				error: valid ? undefined : t("settings.worktreeBranchPrefix.invalid"),
				maxLength: WORKTREE_BRANCH_PREFIX_MAX,
				mono: true,
				onBlur: commit,
				onChange: event => setDraft(event.target.value),
				onKeyDown: event => onDraftKeyDown(event, { onEnter: commit, onEscape: () => setDraft(saved) }),
				placeholder: GUI_WORKTREE_BRANCH_PREFIX,
				spellCheck: false,
				value: draft,
			}}
			label={t("settings.worktreeBranchPrefix")}
		/>
	);
}
