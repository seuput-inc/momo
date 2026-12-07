import { useEffect, useId, useState } from "react";
import {
	GUI_WORKTREE_BRANCH_PREFIX,
	WORKTREE_BRANCH_PREFIX_MAX,
	WORKTREE_BRANCH_PREFIX_PREF,
	worktreeBranchPrefix,
} from "../../../shared/worktree-branch";
import { useT } from "../../lib/i18n";
import { Input } from "../common";
import { SettingsRow } from "./SettingsLayout";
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
		<SettingsRow
			control={
				<Input
					aria-describedby={`${id}-example`}
					error={valid ? undefined : t("settings.worktreeBranchPrefix.invalid")}
					id={id}
					maxLength={WORKTREE_BRANCH_PREFIX_MAX}
					mono
					onBlur={commit}
					onChange={event => setDraft(event.target.value)}
					onKeyDown={event => onDraftKeyDown(event, { onEnter: commit, onEscape: () => setDraft(saved) })}
					placeholder={GUI_WORKTREE_BRANCH_PREFIX}
					spellCheck={false}
					value={draft}
				/>
			}
			footer={
				<span className="sr-only" id={`${id}-example`}>
					{example}
				</span>
			}
			htmlFor={id}
			id="setting-gui-worktreeBranchPrefix"
			label={t("settings.worktreeBranchPrefix")}
		/>
	);
}
