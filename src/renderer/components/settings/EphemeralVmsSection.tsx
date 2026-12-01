/**
 * Settings › Projects & launch › Ephemeral VMs: local recipes (commands the person configures on this computer, or
 * approves from a project's `.momo/vm-recipes.json`) and the VMs they own, with create, stop, resume, destroy and each
 * one's failure. Momo connects no cloud provider: the cost line says so beside the list. Recipes, the ledger, the trust
 * check and the runner are the core's (`native/momo/crates/core/src/vms`); this page only asks. Lazy (Settings is not
 * the first screen) and absent on a paired page, which has no VM channel.
 */
import { Box, FileCode2, FolderInput, Plus, ShieldAlert } from "lucide-react";
import { useCallback, useId, useState } from "react";
import {
	VM_RECIPE_NAME_MAX,
	type VmInstance,
	type VmRecipe,
	type VmRecipeDraft,
	type VmStatus,
	type VmsRequest,
	vmActions,
} from "../../../shared/ephemeral-vms";
import { useT } from "../../lib/i18n";
import { pickWorkspaceDirectory } from "../../lib/workspace-dirs";
import { useVms, useVmsState, vmsApi } from "../../stores/ephemeral-vms";
import { toast, toastError } from "../../stores/toast";
import { Badge, type BadgeVariant, Button, ConfirmDialog, EmptyState, Input, Modal } from "../common";
import { SettingsRow, SettingsSection } from "./SettingsLayout";

const STATUS_VARIANT: Record<VmStatus, BadgeVariant> = {
	creating: "info",
	running: "success",
	stopped: "muted",
	destroying: "warning",
	failed: "error",
};

const EMPTY_DRAFT: VmRecipeDraft = { name: "", create: "", destroy: "", status: "", stop: "", resume: "" };

export function EphemeralVmsSection() {
	const t = useT();
	const onLoadError = useCallback((error: unknown) => toastError({ title: t("settings.vms.loadFailed"), error }), [t]);
	const state = useVmsState(onLoadError);
	const [busy, setBusy] = useState(false);
	const [editing, setEditing] = useState<VmRecipeDraft | null>(null);
	const [reviewing, setReviewing] = useState<VmRecipe | null>(null);
	const [destroying, setDestroying] = useState<VmInstance | null>(null);
	if (!vmsApi()) return null;

	const run = async (request: Exclude<VmsRequest, { action: "list" }>): Promise<boolean> => {
		setBusy(true);
		try {
			const answer = await useVms.getState().change(request);
			if (request.action === "importRepo")
				toast({ message: t("settings.vms.imported", { count: answer.ids?.length ?? 0 }), variant: "info" });
			return true;
		} catch (error) {
			toastError({ title: t("settings.vms.failed"), error });
			return false;
		} finally {
			setBusy(false);
		}
	};
	const recipeOf = (id: string) => state?.recipes.find(recipe => recipe.id === id);
	const importRepo = async () => {
		const project = await pickWorkspaceDirectory({ title: t("settings.vms.importRepo") });
		if (project) await run({ action: "importRepo", project });
	};

	return (
		<SettingsSection
			actions={
				<div className="flex flex-wrap gap-2">
					<Button icon={<Plus />} onClick={() => setEditing(EMPTY_DRAFT)} size="sm" variant="secondary">
						{t("settings.vms.addRecipe")}
					</Button>
					<Button
						disabled={busy}
						icon={<FolderInput />}
						onClick={() => void importRepo()}
						size="sm"
						variant="ghost"
					>
						{t("settings.vms.importRepo")}
					</Button>
				</div>
			}
			description={t("settings.vms.desc")}
			id="ephemeral-vms"
			list
			scope="app"
			title={t("settings.vms.title")}
		>
			<SettingsRow
				description={<span data-vms-cost-note>{t("settings.vms.costNote")}</span>}
				icon={<Box />}
				id="setting-vms-owned"
				label={t("settings.vms.owned", { count: state?.owned ?? 0, max: state?.maxOwned ?? 0 })}
			/>
			{state && state.recipes.length === 0 && (
				<EmptyState icon={<FileCode2 />} size="row" title={t("settings.vms.noRecipes")} />
			)}
			{state?.recipes.map(recipe => (
				<SettingsRow
					badge={
						<Badge size="xs" variant={recipe.source === "repo" ? "attention" : "muted"}>
							{recipe.source === "repo" ? t("settings.vms.sourceRepo") : t("settings.vms.sourceUser")}
						</Badge>
					}
					control={
						<div className="flex flex-wrap justify-end gap-2">
							{recipe.trusted ? (
								<Button
									disabled={busy || recipe.owned >= recipe.maxInstances}
									disabledReason={recipe.owned >= recipe.maxInstances ? t("ipcError.vm_limit") : undefined}
									onClick={() => void run({ action: "create", recipe: recipe.id })}
									size="sm"
									variant="secondary"
								>
									{t("settings.vms.create")}
								</Button>
							) : (
								<Button
									disabled={busy}
									icon={<ShieldAlert />}
									onClick={() => setReviewing(recipe)}
									size="sm"
									variant="secondary"
								>
									{t("settings.vms.review")}
								</Button>
							)}
							{recipe.source === "user" && (
								<Button disabled={busy} onClick={() => setEditing(draftOf(recipe))} size="sm" variant="ghost">
									{t("settings.vms.edit")}
								</Button>
							)}
							<Button
								disabled={busy || recipe.owned > 0}
								disabledReason={recipe.owned > 0 ? t("ipcError.vm_recipe_in_use") : undefined}
								onClick={() => void run({ action: "deleteRecipe", id: recipe.id })}
								size="sm"
								variant="danger-soft"
							>
								{t("common.delete")}
							</Button>
						</div>
					}
					description={
						recipe.trusted
							? t("settings.vms.recipeOwned", { count: recipe.owned, max: recipe.maxInstances })
							: t("settings.vms.needsApproval")
					}
					icon={<FileCode2 />}
					id={`setting-vm-recipe-${recipe.id}`}
					key={recipe.id}
					label={recipe.name}
				/>
			))}
			{state?.instances.map(instance => {
				const recipe = recipeOf(instance.recipe);
				const can = vmActions(instance, recipe);
				return (
					<SettingsRow
						badge={
							<Badge dot pulse={instance.op !== undefined} size="xs" variant={STATUS_VARIANT[instance.status]}>
								{t(`settings.vms.status.${instance.status}`)}
							</Badge>
						}
						control={
							<div className="flex flex-wrap justify-end gap-2">
								{can.cancel && (
									<Button
										disabled={busy}
										onClick={() => void run({ action: "cancel", id: instance.id })}
										size="sm"
										variant="secondary"
									>
										{t("settings.vms.cancelCreate")}
									</Button>
								)}
								{can.stop && (
									<Button
										disabled={busy}
										onClick={() => void run({ action: "stop", id: instance.id })}
										size="sm"
										variant="ghost"
									>
										{t("settings.vms.stop")}
									</Button>
								)}
								{can.resume && (
									<Button
										disabled={busy}
										onClick={() => void run({ action: "resume", id: instance.id })}
										size="sm"
										variant="secondary"
									>
										{t("settings.vms.resume")}
									</Button>
								)}
								{can.refresh && (
									<Button
										disabled={busy}
										onClick={() => void run({ action: "refresh", id: instance.id })}
										size="sm"
										variant="ghost"
									>
										{t("settings.vms.refresh")}
									</Button>
								)}
								{can.destroy && (
									<Button
										disabled={busy}
										onClick={() => setDestroying(instance)}
										size="sm"
										variant="danger-soft"
									>
										{t("settings.vms.destroy")}
									</Button>
								)}
								{can.dismiss && (
									<Button
										disabled={busy}
										onClick={() => void run({ action: "dismiss", id: instance.id })}
										size="sm"
										variant="ghost"
									>
										{t("settings.vms.dismiss")}
									</Button>
								)}
							</div>
						}
						description={
							instance.error ? (
								<span className="text-(--sc-danger)" data-vm-error>
									{instance.error}
								</span>
							) : (
								t("settings.vms.attempt", { attempt: instance.generation })
							)
						}
						icon={<Box />}
						id={`setting-vm-${instance.id}`}
						key={instance.id}
						label={`${recipe?.name ?? instance.recipe} · ${instance.id}`}
					/>
				);
			})}
			<RecipeDialog
				busy={busy}
				draft={editing}
				onClose={() => setEditing(null)}
				onSave={recipe =>
					void run({ action: "saveRecipe", recipe }).then(ok => {
						if (ok) setEditing(null);
					})
				}
			/>
			<ConfirmDialog
				busy={busy}
				confirmLabel={t("settings.vms.approve")}
				message={reviewing ? <RecipeCommands origin={reviewing.origin} recipe={reviewing} /> : null}
				onCancel={() => setReviewing(null)}
				onConfirm={() => {
					const target = reviewing;
					if (!target) return;
					void run({ action: "approve", id: target.id, fingerprint: target.fingerprint }).then(() =>
						setReviewing(null),
					);
				}}
				open={reviewing !== null}
				title={t("settings.vms.approveTitle", { name: reviewing?.name ?? "" })}
			/>
			<ConfirmDialog
				busy={busy}
				confirmLabel={t("settings.vms.destroyConfirm")}
				message={t("settings.vms.destroyBody")}
				onCancel={() => setDestroying(null)}
				onConfirm={() => {
					const target = destroying;
					if (!target) return;
					void run({ action: "destroy", id: target.id, confirm: target.id }).then(() => setDestroying(null));
				}}
				open={destroying !== null}
				title={t("settings.vms.destroyTitle", { name: destroying?.id ?? "" })}
			/>
		</SettingsSection>
	);
}

function draftOf(recipe: VmRecipe): VmRecipeDraft {
	const line = (argv: string[] | undefined) => (argv ?? []).map(quoteArg).join(" ");
	return {
		id: recipe.id,
		name: recipe.name,
		create: line(recipe.commands.create),
		destroy: line(recipe.commands.destroy),
		status: line(recipe.commands.status),
		stop: line(recipe.commands.stop),
		resume: line(recipe.commands.resume),
		timeoutSecs: recipe.timeoutSecs,
		maxInstances: recipe.maxInstances,
	};
}

/**
 * One argument as the core's splitter reads it back (`split_argv`): bare when it holds no space or quote, else in
 * single quotes (taken literally), else in double quotes with a backslash before each double quote.
 */
export function quoteArg(arg: string): string {
	if (arg !== "" && !/[\s"']/.test(arg)) return arg;
	if (!arg.includes("'")) return `'${arg}'`;
	return `"${arg.replaceAll('"', '\\"')}"`;
}

/** The exact commands an approval allows, as the core will run them. */
function RecipeCommands({ recipe, origin }: { recipe: VmRecipe; origin?: string }) {
	const t = useT();
	const rows: Array<[string, string[] | undefined]> = [
		["create", recipe.commands.create],
		["destroy", recipe.commands.destroy],
		["status", recipe.commands.status],
		["stop", recipe.commands.stop],
		["resume", recipe.commands.resume],
	];
	return (
		<div className="flex flex-col gap-2" data-vm-review>
			<p>{t("settings.vms.approveBody", { origin: origin ?? "" })}</p>
			<dl className="flex flex-col gap-1 font-mono text-sc-xs">
				{rows
					.filter((row): row is [string, string[]] => row[1] !== undefined)
					.map(([name, argv]) => (
						<div key={name}>
							<dt className="text-(--sc-text-secondary)">{name}</dt>
							<dd className="break-all">{argv.map(quoteArg).join(" ")}</dd>
						</div>
					))}
			</dl>
		</div>
	);
}

function RecipeDialog({
	draft,
	busy,
	onClose,
	onSave,
}: {
	draft: VmRecipeDraft | null;
	busy: boolean;
	onClose: () => void;
	onSave: (recipe: VmRecipeDraft) => void;
}) {
	const t = useT();
	const formId = useId();
	const [value, setValue] = useState<VmRecipeDraft>(EMPTY_DRAFT);
	const [shown, setShown] = useState<VmRecipeDraft | null>(null);
	// A new draft (another recipe, or the dialog opened again) replaces what was typed.
	if (draft !== shown) {
		setShown(draft);
		if (draft) setValue(draft);
	}
	const field = (key: "create" | "destroy" | "status" | "stop" | "resume", optional: boolean) => (
		<Input
			label={t(`settings.vms.editor.${key}`)}
			mono
			onChange={event => setValue({ ...value, [key]: event.target.value })}
			placeholder={optional ? t("settings.vms.editor.optional") : undefined}
			spellCheck={false}
			value={value[key] ?? ""}
		/>
	);
	const tooLong = value.name.trim().length > VM_RECIPE_NAME_MAX;
	const ready = value.name.trim() !== "" && !tooLong && value.create.trim() !== "" && value.destroy.trim() !== "";
	return (
		<Modal
			footer={
				<>
					<Button onClick={onClose} variant="ghost">
						{t("common.cancel")}
					</Button>
					<Button disabled={busy || !ready} form={formId} type="submit">
						{t("settings.vms.editor.save")}
					</Button>
				</>
			}
			onClose={onClose}
			open={draft !== null}
			title={draft?.id ? t("settings.vms.editor.editTitle") : t("settings.vms.editor.title")}
		>
			<form
				className="flex flex-col gap-3"
				id={formId}
				onSubmit={event => {
					event.preventDefault();
					if (ready) onSave(value);
				}}
			>
				<p className="text-sc-sm text-(--sc-text-secondary)">{t("settings.vms.editor.hint")}</p>
				<Input
					error={tooLong ? t("settings.vms.editor.nameTooLong", { max: VM_RECIPE_NAME_MAX }) : undefined}
					label={t("settings.vms.editor.name")}
					onChange={event => setValue({ ...value, name: event.target.value })}
					value={value.name}
				/>
				{field("create", false)}
				{field("destroy", false)}
				{field("status", true)}
				{field("stop", true)}
				{field("resume", true)}
				<Input
					inputMode="numeric"
					label={t("settings.vms.editor.timeout")}
					onChange={event => {
						const seconds = Number.parseInt(event.target.value, 10);
						setValue({ ...value, timeoutSecs: Number.isFinite(seconds) ? seconds : undefined });
					}}
					value={value.timeoutSecs === undefined ? "" : String(value.timeoutSecs)}
				/>
			</form>
		</Modal>
	);
}
