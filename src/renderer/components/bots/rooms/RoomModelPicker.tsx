/**
 * The model and thinking level of a group: the composer's own list and slider over the models of the computer that keeps
 * the group. A pick goes to every member (`roomModel`); each one's computer finds its own account for it. A chunk of its
 * own, loaded when it is first opened.
 */
import { type RefObject, useEffect, useMemo, useState } from "react";
import type { BotRuns, Room } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { toRoom } from "../../../lib/rooms";
import { effortLabel, heldEffort, modelEffortOptions } from "../../../lib/thinking-label";
import { useBotsStore } from "../../../stores/bots";
import { refreshAccountModels } from "../../../stores/refresh-account-models";
import { toast } from "../../../stores/toast";
import { EmptyState, SkeletonRows, StepSlider } from "../../common";
import { type CoordinatorOption, ProviderModelList } from "../../dialogs/ProviderModelList";
import { DEFAULT_SKELETON_WIDTHS, ModelPickerModal, ModelRefreshButton } from "../../dialogs/picker-shell";
import { AccountTargetNotice, useAccountTarget } from "../../settings/accounts/account-target";
import { toastFailure } from "../bot-kit";
import { runsRoute } from "./bot-runs";

const WHY = {
	offline: "bots.groups.model.offline",
	old: "bots.groups.model.old",
	missing: "bots.groups.model.missing",
} as const;

export default function RoomModelPicker({
	room,
	runs,
	box,
	onClose,
}: {
	room: Room;
	runs: BotRuns | undefined;
	box: RefObject<HTMLElement | null>;
	onClose: () => void;
}) {
	const t = useT();
	const { accountsStore, api } = useAccountTarget(room.device, true);
	const accounts = accountsStore(s => s.accounts);
	const loaded = accountsStore(s => s.loaded);
	const error = accountsStore(s => s.error);
	const load = accountsStore(s => s.load);
	const [picking, setPicking] = useState<{ key: string | null; runs: BotRuns } | null>(null);
	useEffect(() => void load(true, true), [load]);
	const active = useMemo(() => accounts.filter(account => account.enabled), [accounts]);
	const shown = picking?.runs ?? runs;
	const route = runsRoute(accounts, shown);
	const levels = (option: Pick<CoordinatorOption, "account" | "model">) =>
		option.model.reasoning === false
			? []
			: modelEffortOptions(option.model.reasoningEfforts ?? [], option.account.backend.kind !== "omp");
	const set = async (option: Pick<CoordinatorOption, "account" | "model">, key: string | null, effort?: string) => {
		if (picking) return false;
		const model = {
			backend: option.account.backend,
			modelId: option.model.id,
			...(option.model.subProvider && { subProvider: option.model.subProvider }),
			...(effort && { effort }),
		};
		setPicking({ key, runs: model });
		try {
			const { roomModelNotSet: missed = [] } = await useBotsStore
				.getState()
				.command({ action: "roomModel", ...toRoom(room), model });
			if (missed.length > 0) {
				const names = missed.map(({ name, reason }) => (reason === "failed" ? name : t(WHY[reason], { name })));
				toast({ variant: "warning", message: t("bots.groups.model.notSet", { names: names.join(", ") }) });
			}
			return true;
		} catch (cause) {
			toastFailure(t("bots.groups.model.failed"))(cause);
			return false;
		} finally {
			setPicking(null);
		}
	};
	const options = route ? levels(route) : [];
	const held = heldEffort(options, shown?.effort ?? "off");
	return (
		<ModelPickerModal ariaLabel={t("bots.groups.model", { name: room.name })} box={box} onClose={onClose} open>
			<div className="flex h-full min-h-0 flex-col" data-bot-room-model-picker>
				<ProviderModelList
					actions={
						<ModelRefreshButton
							disabled={!api || !loaded}
							onRefresh={() =>
								api && refreshAccountModels(accountsStore.getState(), api, { device: room.device })
							}
						/>
					}
					activeAccounts={active}
					currentSelection={
						route && {
							accountId: route.account.id,
							modelId: route.model.id,
							subProvider: route.model.subProvider ?? null,
						}
					}
					device={room.device}
					disabled={picking !== null}
					emptyState={
						!loaded || error ? (
							room.device || error ? (
								<AccountTargetNotice error={error} retry={() => void load(true)} />
							) : (
								<SkeletonRows
									className="py-2"
									label={t("modelPicker.loading")}
									widths={DEFAULT_SKELETON_WIDTHS}
								/>
							)
						) : active.length === 0 ? (
							<EmptyState size="sm" title={t("modelPicker.noAccountsTitle")} />
						) : undefined
					}
					footer={
						route &&
						options.length > 1 && (
							<div className="shrink-0 border-t border-(--sc-line) px-3 pt-1.5 pb-2" data-model-picker-thinking>
								<StepSlider
									disabled={picking !== null}
									label={t("input.runSettings.thinking")}
									onChange={effort => void set(route, null, effort)}
									optionAttr="data-thinking-option"
									options={options.map(value => ({ value, label: effortLabel(t, value) }))}
									value={held}
								/>
							</div>
						)
					}
					onClose={onClose}
					open
					selectOption={async option => {
						const efforts = levels(option);
						const kept = shown?.effort && efforts.includes(shown.effort) ? shown.effort : undefined;
						const done = await set(option, option.key, kept ?? (efforts.includes("auto") ? "auto" : efforts[0]));
						if (done) onClose();
						return done;
					}}
					switchingKey={picking?.key}
				/>
			</div>
		</ModelPickerModal>
	);
}
