/**
 * Multi-Account & Cross-Runtime Fallback / Failover chain editor.
 *
 * Lets users configure automatic failover triggers (`rate_limit`, `quota_exhausted`,
 * `auth_error`, `overloaded`, `unavailable`), an ordered default fallback chain across
 * ANY enabled registered accounts (same provider 1:N or cross-runtime), and optional
 * collapsed per-role override chains.
 */

import { ArrowDown, ArrowUp, Plus, Trash2 } from "lucide-react";
import { useMemo, useState } from "react";
import {
	accountDisplayIdentity,
	enabledAccounts,
	type RegisteredAccount,
	roleModelEffort,
	roleModelKey,
} from "../../../../shared/accounts";
import {
	type AccountModelRef,
	accountModelRefKey,
	FALLBACK_TRIGGERS,
	type FallbackConfig,
	type FallbackTrigger,
} from "../../../../shared/orchestration";
import { useT } from "../../../lib/i18n";
import { effortLabel } from "../../../lib/thinking-label";
import { BackendMark } from "../../agent-backends/BackendMark";
import { Badge, Button, Collapse, DisclosureButton, IconButton, Switch } from "../../common";
import { AccountModelSelect } from "../accounts/AccountModelSelect";

export interface OrchestrationFallbackCardProps {
	accounts: readonly RegisteredAccount[];
	device?: string;
	fallback: FallbackConfig;
	saving?: boolean;
	onToggleEnabled: (enabled: boolean) => Promise<void>;
	onToggleTrigger: (trigger: FallbackTrigger) => Promise<void>;
	onChangeDefaultChain: (chain: AccountModelRef[]) => Promise<void>;
	onChangeRoleChain: (role: string, chain: AccountModelRef[]) => Promise<void>;
}

const TRIGGER_LABEL_KEYS: Readonly<Record<FallbackTrigger, string>> = {
	rate_limit: "orchestration.fallback.trigger.rateLimit",
	quota_exhausted: "orchestration.fallback.trigger.quotaExhausted",
	auth_error: "orchestration.fallback.trigger.authError",
	overloaded: "orchestration.fallback.trigger.overloaded",
	unavailable: "orchestration.fallback.trigger.unavailable",
};

const OVERRIDE_ROLES = [
	{ key: "defaultCoordinator", labelKey: "orchestration.role.coordinator.title" },
	{ key: "worker", labelKey: "orchestration.role.worker.title" },
	{ key: "review", labelKey: "orchestration.role.review.title" },
	{ key: "design", labelKey: "orchestration.role.design.title" },
	{ key: "fastHelper", labelKey: "orchestration.role.fastHelper.title" },
] as const;

function ChainEditor({
	accounts,
	device,
	chain,
	disabled,
	onChange,
	emptyHint,
	addAriaLabel,
}: {
	accounts: readonly RegisteredAccount[];
	device?: string;
	chain: readonly AccountModelRef[];
	disabled: boolean;
	onChange: (next: AccountModelRef[]) => void;
	emptyHint: string;
	addAriaLabel: string;
}) {
	const t = useT();
	const [pendingRef, setPendingRef] = useState<AccountModelRef | null>(null);
	const accountById = useMemo(() => new Map(accounts.map(account => [account.id, account])), [accounts]);
	// Keyed by family row: a step saved on an Antigravity effort row (`gemini-4-neon-high`) already holds `gemini-4-neon`.
	const existingKeys = useMemo(() => new Set(chain.map(ref => roleModelKey(accounts, ref))), [accounts, chain]);

	const move = (index: number, delta: -1 | 1) => {
		const target = index + delta;
		if (target < 0 || target >= chain.length) return;
		const next = [...chain];
		const [item] = next.splice(index, 1);
		if (item) next.splice(target, 0, item);
		onChange(next);
	};

	const remove = (index: number) => {
		const next = chain.filter((_, i) => i !== index);
		onChange(next);
	};

	const addStep = () => {
		if (!pendingRef) return;
		if (existingKeys.has(roleModelKey(accounts, pendingRef))) return;
		onChange([...chain, pendingRef]);
		setPendingRef(null);
	};

	return (
		<div className="flex flex-col gap-2">
			{chain.length === 0 ? (
				<p className="px-1 py-1 text-sc-md text-(--sc-text-muted)">{emptyHint}</p>
			) : (
				<div className="flex flex-col divide-y divide-(--sc-line) rounded-(--sc-radius-md) border border-(--sc-line-strong) bg-(--sc-surface-sidebar)">
					{chain.map((ref, index) => {
						const account = accountById.get(ref.accountId);
						const { model, effort } = roleModelEffort(accounts, ref);
						const key = accountModelRefKey(ref);
						return (
							<div className="flex items-center gap-2.5 px-3 py-2" data-fallback-step={index} key={key}>
								<Badge variant="default">{index + 1}</Badge>
								{account && <BackendMark backend={account.backend} className="size-4 shrink-0" />}
								<div className="min-w-0 flex-1">
									<div className="break-words text-sc-sm font-medium text-(--sc-text)">
										{account ? accountDisplayIdentity(account, accounts, t) : ref.accountId}
										<span className="block font-normal text-(--sc-text-muted)">
											{model?.name ?? ref.modelId}
										</span>
									</div>
								</div>
								{effort && (
									<Badge data-fallback-effort={effort} variant="default">
										{effortLabel(t, effort)}
									</Badge>
								)}
								<div className="flex shrink-0 items-center gap-0.5">
									<IconButton
										disabled={disabled || index === 0}
										icon={<ArrowUp />}
										label={t("orchestration.fallback.moveUp")}
										onClick={() => move(index, -1)}
										size="sm"
										variant="ghost"
									/>
									<IconButton
										disabled={disabled || index === chain.length - 1}
										icon={<ArrowDown />}
										label={t("orchestration.fallback.moveDown")}
										onClick={() => move(index, 1)}
										size="sm"
										variant="ghost"
									/>
									<IconButton
										disabled={disabled}
										icon={<Trash2 />}
										label={t("orchestration.fallback.removeStep")}
										onClick={() => remove(index)}
										size="sm"
										tone="danger"
										variant="ghost"
									/>
								</div>
							</div>
						);
					})}
				</div>
			)}

			<div className="flex flex-wrap items-center gap-2">
				<div className="min-w-0 flex-1">
					<AccountModelSelect
						device={device}
						accounts={accounts}
						ariaLabel={addAriaLabel}
						disabled={disabled}
						excludeKeys={existingKeys}
						onChange={setPendingRef}
						placeholder={t("orchestration.fallback.pickStep")}
						value={pendingRef}
					/>
				</div>
				<Button
					data-fallback-add-step
					disabled={disabled || !pendingRef}
					icon={<Plus />}
					onClick={addStep}
					size="sm"
					variant="secondary"
				>
					{t("orchestration.fallback.addStep")}
				</Button>
			</div>
		</div>
	);
}

export function OrchestrationFallbackCard({
	accounts,
	device,
	fallback,
	saving = false,
	onToggleEnabled,
	onToggleTrigger,
	onChangeDefaultChain,
	onChangeRoleChain,
}: OrchestrationFallbackCardProps) {
	const t = useT();
	const activeAccounts = useMemo(() => enabledAccounts(accounts), [accounts]);
	const hasRoleOverrides = Object.keys(fallback.roleChains).length > 0;
	const [overridesOpen, setOverridesOpen] = useState(hasRoleOverrides);

	return (
		<div className="flex flex-col gap-3" data-orchestration-fallback="true">
			<div className="flex flex-col gap-3 py-2">
				<div className="flex items-center justify-between gap-3">
					<div className="min-w-0 flex-1">
						<div className="text-sc-md font-medium text-(--sc-text)">
							{t("orchestration.fallback.enableTitle")}
						</div>
						<p className="mt-0.5 text-sc-md break-keep text-(--sc-text-muted)">
							{t("orchestration.fallback.enableDesc")}
						</p>
					</div>
					<Switch
						aria-label={t("orchestration.fallback.enableTitle")}
						checked={fallback.enabled}
						disabled={saving || activeAccounts.length === 0}
						onCheckedChange={checked => void onToggleEnabled(checked)}
					/>
				</div>

				<div className="flex flex-col gap-1.5 border-t border-(--sc-line) pt-3">
					<span className="text-sc-xs font-medium text-(--sc-text-secondary)">
						{t("orchestration.fallback.triggersTitle")}
					</span>
					<div className="flex flex-wrap gap-1.5">
						{FALLBACK_TRIGGERS.filter(trigger => trigger !== "quota_exhausted" && trigger !== "rate_limit").map(
							trigger => {
								const active = fallback.triggers.includes(trigger);
								return (
									<Button
										aria-pressed={active}
										data-fallback-trigger={trigger}
										disabled={saving || !fallback.enabled}
										key={trigger}
										onClick={() => void onToggleTrigger(trigger)}
										size="sm"
										variant={active ? "primary" : "secondary"}
									>
										{t(TRIGGER_LABEL_KEYS[trigger])}
									</Button>
								);
							},
						)}
					</div>
				</div>

				<div className="flex flex-col gap-2 border-t border-(--sc-line) pt-3">
					<span className="text-sc-xs font-medium text-(--sc-text-secondary)">
						{t("orchestration.fallback.defaultChainTitle")}
					</span>
					<ChainEditor
						device={device}
						accounts={activeAccounts}
						addAriaLabel={t("orchestration.fallback.defaultChainTitle")}
						chain={fallback.defaultChain}
						disabled={saving || activeAccounts.length === 0}
						emptyHint={t("orchestration.fallback.emptyChain")}
						onChange={next => void onChangeDefaultChain(next)}
					/>
				</div>
			</div>

			{activeAccounts.length > 0 && (
				<div className="flex flex-col gap-2">
					<DisclosureButton
						className="self-start"
						data-orchestration-role-overrides-toggle
						inline
						onToggle={() => setOverridesOpen(prev => !prev)}
						open={overridesOpen}
					>
						{t("orchestration.fallback.roleOverridesToggle")}
					</DisclosureButton>
					<Collapse open={overridesOpen}>
						<div className="flex flex-col gap-3 py-2">
							{OVERRIDE_ROLES.map(role => (
								<div className="flex flex-col gap-1.5" data-role-fallback-chain={role.key} key={role.key}>
									<span className="text-sc-xs font-medium text-(--sc-text-secondary)">{t(role.labelKey)}</span>
									<ChainEditor
										device={device}
										accounts={activeAccounts}
										addAriaLabel={t(role.labelKey)}
										chain={fallback.roleChains[role.key] ?? []}
										disabled={saving}
										emptyHint={t("orchestration.fallback.usesDefaultChain")}
										onChange={next => void onChangeRoleChain(role.key, next)}
									/>
								</div>
							))}
						</div>
					</Collapse>
				</div>
			)}
		</div>
	);
}
