/**
 * A role's reasoning effort under its model select (Settings › Orchestration and the composer's Orchestration
 * popover): Default (the CLI's own) plus the levels the role's model reports (`reasoningEfforts`). Nothing renders for
 * a model with one level or none, or on an OMP account, whose sessions keep omp's own thinking level. A role saved on an
 * Antigravity effort row (`gemini-4-neon-high`) shows that level, and any pick saves the family row with the chosen
 * `effort` (none for Default), the pair Rust opens the role's lane with (`sidecar.open {effort}`).
 */

import { type RegisteredAccount, roleModelEffort } from "../../../../shared/accounts";
import type { AccountModelRef } from "../../../../shared/orchestration";
import { isThinkingLevel } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { Select } from "../../common";

/** A level as the model picker names it; one Momo has no name for shows as the provider spells it. */
export function effortLabel(t: (key: string) => string, level: string): string {
	return isThinkingLevel(level) ? t(`input.thinking.name.${level}`) : level;
}

/** The levels a role's model offers, when it offers a choice; empty otherwise. */
export function roleEffortOptions(accounts: readonly RegisteredAccount[], ref: AccountModelRef | null): string[] {
	if (!ref) return [];
	const account = accounts.find(candidate => candidate.id === ref.accountId);
	if (!account || account.backend.kind === "omp") return [];
	const levels = roleModelEffort(accounts, ref).model?.reasoningEfforts ?? [];
	return levels.length > 1 ? levels : [];
}

export function RoleEffortChoice({
	accounts,
	value,
	label,
	disabled,
	onChange,
}: {
	accounts: readonly RegisteredAccount[];
	value: AccountModelRef | null;
	label: string;
	disabled?: boolean;
	onChange: (next: AccountModelRef) => void;
}) {
	const t = useT();
	const options = roleEffortOptions(accounts, value);
	const { model, effort } = value ? roleModelEffort(accounts, value) : { model: undefined, effort: undefined };
	if (!value || !model || options.length === 0) return null;
	const current = effort && options.includes(effort) ? effort : "";
	return (
		<div className="mt-1.5">
			<Select
				aria-label={`${label} · ${t("input.runSettings.thinking")}`}
				controlSize="sm"
				data-role-effort={current || "default"}
				disabled={disabled}
				onChange={event => {
					const { effort: _previous, ...rest } = value;
					const next = { ...rest, modelId: model.id };
					onChange(event.target.value ? { ...next, effort: event.target.value } : next);
				}}
				value={current}
			>
				<option value="">{t("input.thinking.name.default")}</option>
				{options.map(level => (
					<option key={level} value={level}>
						{effortLabel(t, level)}
					</option>
				))}
			</Select>
		</div>
	);
}
