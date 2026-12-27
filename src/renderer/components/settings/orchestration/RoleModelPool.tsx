import { X } from "lucide-react";
import { type RegisteredAccount, roleModelKey, uniqueRoleModels } from "../../../../shared/accounts";
import { canGenerateImage } from "../../../../shared/image-routes";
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

/**
 * The grid a list of stacked role blocks sits in (`RoleModelPool` `stacked`): the model, which takes the room and
 * truncates, then effort, speed and ×, each as wide as the widest one any role has, 12 px apart (a touch icon
 * draws at 32 px and reaches 6 px beyond each edge).
 */
export const ROLE_STACK_GRID =
	"grid grid-cols-[minmax(0,1fr)_auto_auto_auto] gap-x-3 [--hit-gap-x:12px] [--hit-gap-y:12px]";

export function RoleModelPool({
	accounts,
	config,
	role,
	id,
	device,
	disabled,
	onChange,
	align = "end",
	stacked = false,
	className,
}: {
	accounts: readonly RegisteredAccount[];
	config: OrchestrationConfig;
	role: Exclude<OrchestrationRoleKey, "defaultCoordinator">;
	id?: string;
	device?: string;
	disabled?: boolean;
	/** Which edge the model lines sit on: the trailing one beside a setting row's label, the leading one in a list. */
	align?: "start" | "end";
	/**
	 * A narrow touch surface (the phone's Run sheet, a touch popover, Settings on a phone): the role is a block of its
	 * own inside a `ROLE_STACK_GRID`, its name heading it with + at the trailing edge, then one line per model that
	 * never wraps. The block draws the role's name itself, so its parent draws no label.
	 */
	stacked?: boolean;
	className?: string;
	onChange: (models: AccountModelRef[]) => void;
}) {
	const t = useT();
	// Touch icons draw at 32 px and reach 6 px beyond each edge, including across wrapped lines.
	const touch = useShellInput() === "touch";
	const gap = touch ? "gap-3 [--hit-gap-x:12px] [--hit-gap-y:12px]" : "gap-1";
	// In the popover's narrow column, and in a stacked block, the lines are the parent grid's own tracks.
	const shared = stacked || align === "start";
	const label = t(`orchestration.role.${role}.title`);
	const defaultLabel = t(
		role === "curator"
			? "orchestration.role.curator.rules"
			: role === "image"
				? "orchestration.role.image.auto"
				: "orchestration.role.inheritCoordinator",
	);
	// Image generation lists only what momo_generate_image can make an image with, never a chat-only route.
	const canPick = role === "image" ? canGenerateImage : undefined;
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
			canPick={canPick}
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
	// widest control any role has there. A stacked block is the same line on four columns, + moved up beside the
	// role's name: a touch line's 32 px icons, 12 px apart, would not fit a fifth beside a readable model name, and a
	// row that wrapped instead dropped ⚡, × and + onto a second line, differently on every line (#549). Only Settings
	// on a touch tablet, which has the width, still lays a line out as a row that may wrap.
	const columns = stacked
		? "grid grid-cols-subgrid"
		: touch
			? null
			: align === "start"
				? "grid grid-cols-subgrid"
				: "grid grid-cols-[minmax(0,13rem)_6.75rem_minmax(1.5rem,auto)_1.5rem_1.5rem] gap-x-1";
	const labelClass =
		align === "start" ? "text-sc-xs text-(--sc-text-muted)" : "text-sc-md font-medium text-(--sc-text)";
	return (
		<div
			className={cx(
				"min-w-0",
				stacked ? "col-span-full gap-y-3" : "gap-y-1",
				!stacked && align === "start" && "col-span-5",
				columns ?? cx("flex flex-col", gap, align === "start" ? "items-start" : "items-end"),
				className,
			)}
			data-orchestration-role={role}
			data-role-stacked={stacked || undefined}
			id={id}
		>
			{stacked && models.length > 0 && (
				<div className="col-span-full flex min-h-8 min-w-0 items-center gap-3" data-role-head>
					<span className={cx("min-w-0 flex-1 truncate", labelClass)}>{label}</span>
					<div className="flex" data-role-cell="add">
						{addSlot}
					</div>
				</div>
			)}
			{(models.length > 0 ? models : [null]).map((value, index) => {
				const displayAccounts = value ? roleDisplayAccounts(accounts, value) : accounts;
				const optionLabel = value && models.length > 1 ? `${label} · ${value.modelId}` : label;
				const replace = (next: AccountModelRef | null) => update(index, next);
				// In the popover's narrow column the model takes the columns its line leaves empty (no effort, then no
				// speed tier either; a role with no model, the whole line), so a name is cut only where the line is full.
				// × and + keep their columns.
				const hasEffort = roleEffortOptions(displayAccounts, value).length > 0;
				const hasSpeed = roleSpeedOptions(displayAccounts, value).length > 0;
				const modelSpan = !shared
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
							stacked && !value
								? "col-span-full flex min-h-8 min-w-0 items-center gap-3"
								: columns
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
						{stacked && !value && <span className={cx("min-w-0 flex-1 truncate", labelClass)}>{label}</span>}
						<div
							className={cx(
								"flex min-w-0",
								// A stacked line is as tall as its 32 px icons; a role with no model keeps its one choice
								// beside its name, at most as wide as the room the name leaves.
								stacked ? (value ? cx(modelSpan, "*:h-8!") : "max-w-[70%] *:h-8!") : columns && modelSpan,
							)}
							data-role-cell="model"
						>
							<AccountModelSelect
								device={device}
								useAutoEffort
								accounts={displayAccounts}
								ariaLabel={label}
								canPick={canPick}
								disabled={disabled}
								excludeKeys={excluding(index)}
								// A stacked line's model fills its column without the chevron, which a narrow phone needs for the name.
								fill={
									stacked
										? value
											? "compact"
											: false
										: columns === null
											? false
											: align === "start"
												? "compact"
												: true
								}
								inheritLabel={models.length > 1 ? t("providerCfg.form.modelRemove") : defaultLabel}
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
											columns && "col-start-2 flex items-center *:min-w-0 *:flex-1",
											columns &&
												(stacked
													? "h-8 [&_select]:h-8!"
													: "h-(--sc-button-sm) [&_select]:h-(--sc-button-sm)!"),
											columns && shared && "[&_select]:pr-6! [&_select]:pl-2! [&_svg]:right-1.5!",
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
						{!stacked && value && index === models.length - 1 && (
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
