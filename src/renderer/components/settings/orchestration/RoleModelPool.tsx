import { X } from "lucide-react";
import { type RegisteredAccount, roleModelKey, uniqueRoleModels } from "../../../../shared/accounts";
import {
	type AccountModelRef,
	type OrchestrationConfig,
	type OrchestrationRoleKey,
	roleModels,
} from "../../../../shared/orchestration";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { roleEffortOptions } from "../../../lib/role-effort";
import { IconButton } from "../../common";
import { AccountModelSelect } from "../accounts/AccountModelSelect";
import { RoleEffortChoice } from "./RoleEffortChoice";
import { RoleSpeedChoice, roleSpeedOptions } from "./RoleSpeedChoice";
import { roleDisplayAccounts } from "./role-display";

export function RoleModelPool({
	accounts,
	config,
	role,
	device,
	disabled,
	onChange,
	align = "end",
}: {
	accounts: readonly RegisteredAccount[];
	config: OrchestrationConfig;
	role: Exclude<OrchestrationRoleKey, "defaultCoordinator">;
	device?: string;
	disabled?: boolean;
	/** Which edge the model lines sit on: the trailing one beside a setting row's label, the leading one in a list. */
	align?: "start" | "end";
	onChange: (models: AccountModelRef[]) => void;
}) {
	const t = useT();
	// Touch icons draw at 32 px and reach 6 px beyond each edge, including across wrapped lines.
	const touch = useShellInput() === "touch";
	const gap = touch ? "gap-3 [--hit-gap-x:12px] [--hit-gap-y:12px]" : "gap-1";
	const label = t(`orchestration.role.${role}.title`);
	const models = uniqueRoleModels(accounts, roleModels(config, role));
	const keys = models.map(model => roleModelKey(accounts, model));
	const excluding = (index: number) => new Set(keys.filter((_, other) => index !== other));
	const update = (index: number, next: AccountModelRef | null) => {
		const updated = [...models];
		updated.splice(index, 1, ...(next ? [next] : []));
		onChange(updated);
	};
	const addSlot = (
		<AccountModelSelect
			addIcon
			device={device}
			useAutoEffort
			accounts={accounts}
			ariaLabel={`${label} · ${t("orchestration.role.addModel")}`}
			disabled={disabled}
			excludeKeys={excluding(models.length)}
			placeholder={t("orchestration.role.addModel")}
			onChange={next => next && update(models.length, next)}
			value={null}
		/>
	);
	// One line per model, every line on the same five columns: [model ▾] [effort ▾] [⚡] [×] [+], a control a line
	// lacks leaving its column empty, so the lines of a role and of the roles around it line up. With a pointer the
	// line never wraps (the model's name truncates first). In Settings the columns are fixed widths; in the Run
	// popover's narrow column (`align="start"`) they are the section grid's own tracks (subgrid), as wide as the
	// widest control any role has there. On a touch screen, whose icons are 32 px with 12 px between them, a line is a
	// row that still wraps when narrow.
	const columns = touch
		? null
		: align === "start"
			? "grid grid-cols-subgrid"
			: "grid grid-cols-[minmax(0,13rem)_6.75rem_minmax(1.5rem,auto)_1.5rem_1.5rem] gap-x-1";
	return (
		<div
			className={cx(
				"min-w-0 gap-y-1",
				align === "start" && "col-span-5",
				columns ?? cx("flex flex-col", gap, align === "start" ? "items-start" : "items-end"),
			)}
			data-orchestration-role={role}
		>
			{(models.length > 0 ? models : [null]).map((value, index) => {
				const displayAccounts = value ? roleDisplayAccounts(accounts, value) : accounts;
				const optionLabel = value && models.length > 1 ? `${label} · ${value.modelId}` : label;
				const replace = (next: AccountModelRef | null) => update(index, next);
				// In the popover's narrow column the model takes the columns its line leaves empty (no effort, then no
				// speed tier either; a role with no model, the whole line), so a name is cut only where the line is full.
				// × and + keep their columns.
				const hasEffort = roleEffortOptions(displayAccounts, value).length > 0;
				const hasSpeed = roleSpeedOptions(displayAccounts, value).length > 0;
				const modelSpan =
					align !== "start"
						? "col-start-1"
						: !value
							? "col-span-full"
							: hasEffort
								? "col-start-1"
								: hasSpeed
									? "col-start-1 col-end-3"
									: "col-start-1 col-end-4";
				return (
					<div
						className={
							columns
								? cx("col-span-full items-center", columns)
								: cx(
										"flex max-w-full min-w-0 flex-wrap items-center",
										gap,
										align === "start" ? "justify-start" : "justify-end",
									)
						}
						data-role-model-row={index}
						key={index === 0 ? "primary" : (keys[index] ?? index)}
					>
						<div className={cx("flex min-w-0", columns && modelSpan)} data-role-cell="model">
							<AccountModelSelect
								device={device}
								useAutoEffort
								accounts={displayAccounts}
								ariaLabel={label}
								disabled={disabled}
								excludeKeys={excluding(index)}
								fill={columns === null ? false : align === "start" ? "compact" : true}
								inheritLabel={
									models.length > 1
										? t("providerCfg.form.modelRemove")
										: t("orchestration.role.inheritCoordinator")
								}
								placeholder={t("orchestration.role.chooseModel")}
								onChange={replace}
								value={value}
							/>
						</div>
						{value && (
							<>
								{hasEffort && (
									<div
										// The effort select is as tall as the buttons it sits between.
										className={cx(
											"min-w-0",
											columns &&
												"col-start-2 flex h-(--sc-button-sm) items-center *:min-w-0 *:flex-1 [&_select]:h-(--sc-button-sm)!",
											columns && align === "start" && "[&_select]:pr-6! [&_select]:pl-2! [&_svg]:right-1.5!",
										)}
										data-role-cell="effort"
									>
										<RoleEffortChoice
											accounts={displayAccounts}
											disabled={disabled}
											label={optionLabel}
											onChange={replace}
											value={value}
										/>
									</div>
								)}
								{hasSpeed && (
									<div
										className={cx("flex items-center", gap, columns && "col-start-3")}
										data-role-cell="speed"
									>
										<RoleSpeedChoice
											accounts={displayAccounts}
											disabled={disabled}
											label={optionLabel}
											onChange={replace}
											value={value}
										/>
									</div>
								)}
								<div className={cx("flex", columns && "col-start-4")} data-role-cell="remove">
									<IconButton
										data-role-model-remove
										disabled={disabled}
										icon={<X />}
										label={`${optionLabel} · ${t("providerCfg.form.modelRemove")}`}
										size="sm"
										onClick={() => replace(null)}
									/>
								</div>
							</>
						)}
						{value && index === models.length - 1 && (
							<div className={cx("flex", columns && "col-start-5")} data-role-cell="add">
								{addSlot}
							</div>
						)}
					</div>
				);
			})}
		</div>
	);
}
