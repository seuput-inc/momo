/**
 * New task sheet: project, computer, optional worktree (name, base, sparse preset,
 * setup draft), first prompt and attachments. Submit delegates to `stores/new-tasks.ts`.
 */

import { Paperclip } from "lucide-react";
import { type CSSProperties, type DragEvent, useEffect, useId, useMemo, useRef, useState } from "react";
import { isMomoWorktreeFolder } from "../../../shared/project-origin";
import type { RpcGitBranch, RpcSetupDraft, RpcSparsePreset, RpcWorktreeCreateResult } from "../../../shared/rpc-types";
import {
	GUI_WORKTREE_BRANCH_PREFIX,
	WORKTREE_BRANCH_PREFIX_PREF,
	worktreeBranchPrefix,
} from "../../../shared/worktree-branch";
import { useSessionList } from "../../hooks/use-session-list";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { inlineFailure } from "../../lib/error-detail";
import { basename } from "../../lib/format";
import { translate, useT } from "../../lib/i18n";
import { createTabRpc, type TabRpc, useTabRpc } from "../../lib/tab-rpc";
import { pickWorkspaceDirectory } from "../../lib/workspace-dirs";
import { setNewTaskAnnouncer, startNewTask, worktreeSlug } from "../../stores/new-tasks";
import { useFocusedTabDevice, useRemoteStore } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import {
	AutoTitleButton,
	Button,
	Checkbox,
	Chip,
	Collapse,
	FieldLabel,
	Input,
	Modal,
	Radio,
	Select,
	TextArea,
} from "../common";
import { DialogFooterActions, requireRpc, useBusyAction } from "./picker-shell";

export function announcePreparation(
	result: RpcWorktreeCreateResult,
	t: (key: string, params?: Record<string, string | number>) => string,
): void {
	const { base, seed, setup } = result;
	if (!base && !seed && !setup) return;
	const lines = [
		base &&
			(base.error
				? t("worktree.baseFetchFailed", { ref: base.ref })
				: !base.fetched
					? t("worktree.baseRecent", { ref: base.ref })
					: base.behind
						? t("worktree.baseFetched", { ref: base.ref, count: base.behind })
						: t("worktree.baseUpToDate", { ref: base.ref })),
		seed &&
			(seed.skipped.length
				? t("worktree.seedCopiedSkipped", { count: seed.copied, skipped: seed.skipped.length })
				: t("worktree.seedCopied", { count: seed.copied })),
		setup &&
			(setup.ok ? t("worktree.setupOk") : t(setup.timedOut ? "worktree.setupTimedOut" : "worktree.setupFailed")),
	].filter(Boolean);
	const detail = [
		...(base?.error ? [base.error] : (base?.subjects ?? [])),
		...(seed?.skipped.map(item => `${item.path}: ${item.reason}`) ?? []),
		...(setup && !setup.ok ? [setup.logPath, setup.outputTail] : []),
	].join("\n");
	toast({
		variant: base?.error || (setup && !setup.ok) ? "warning" : "info",
		message: lines.join(" · "),
		...(detail ? { detail } : {}),
	});
}

setNewTaskAnnouncer(made => announcePreparation(made, translate));

const CHECK_ROW = "flex min-h-8 cursor-pointer items-center gap-2 text-sc-md text-(--sc-text)";
type BaseChoice = "HEAD" | "default" | "ref";
const BASE_KEYS: Record<BaseChoice, string> = {
	HEAD: "worktree.baseHead",
	default: "worktree.baseDefault",
	ref: "newTask.baseRef",
};
const LOCAL = "";

function useDeviceRpc(device: string | undefined): TabRpc | null {
	const focusedRpc = useTabRpc();
	const focusedDevice = useFocusedTabDevice();
	const otherTab = useTabsStore(s => s.tabs.find(tab => tab.device === device && !tab.placeholder)?.id);
	return useMemo(
		() =>
			focusedDevice === device ? focusedRpc : otherTab ? createTabRpc(ensureTabRuntime(otherTab).command) : null,
		[device, focusedDevice, focusedRpc, otherTab],
	);
}

function useProjects(device: string | undefined, pinned: readonly string[]): string[] {
	const { sessions } = useSessionList("global", device);
	return useMemo(() => {
		const seen = new Map<string, number>();
		for (const s of sessions) {
			if (s.kind === "chat" || isMomoWorktreeFolder(s.cwd)) continue;
			const at = Date.parse(s.modified) || 0;
			if ((seen.get(s.cwd) ?? -1) < at) seen.set(s.cwd, at);
		}
		const recent = [...seen.entries()].sort((a, b) => b[1] - a[1]).map(([cwd]) => cwd);
		return [...new Set([...pinned.filter(Boolean), ...recent])].slice(0, 15);
	}, [sessions, pinned]);
}

export function WorktreeDialog() {
	const t = useT();
	const formId = useId();
	const branchListId = useId();
	const dialog = useUiStore(s => s.worktreeDialog);
	const close = useUiStore(s => s.closeWorktreeDialog);
	const sessionCwd = useSessionStore(s => s.cwd);
	const focusedDevice = useFocusedTabDevice();
	const hosts = useRemoteStore(s => s.state?.hosts);

	const [device, setDevice] = useState<string | undefined>(undefined);
	const nameOfBot = useBotFolderName();
	const [project, setProject] = useState("");
	const [prompt, setPrompt] = useState("");
	const [files, setFiles] = useState<File[]>([]);
	const [worktree, setWorktree] = useState(true);
	const [name, setName] = useState("");
	const [base, setBase] = useState<BaseChoice>("HEAD");
	const [ref, setRef] = useState("");
	const [sparse, setSparse] = useState("");
	const [presets, setPresets] = useState<RpcSparsePreset[]>([]);
	const [draft, setDraft] = useState<RpcSetupDraft | null>(null);
	const [draftText, setDraftText] = useState("");
	const [draftOpen, setDraftOpen] = useState(false);
	const [branches, setBranches] = useState<RpcGitBranch[]>([]);
	const [branchPrefix, setBranchPrefix] = useState<string | null>(null);
	const fileInput = useRef<HTMLInputElement>(null);
	const suggestAction = useBusyAction();
	const draftAction = useBusyAction();

	const rpc = useDeviceRpc(device);
	const startDevice = dialog?.device === undefined ? focusedDevice : (dialog.device ?? undefined);
	/** The folder `on` starts with: the one the sheet opened for, else the focused tab's. */
	const startProject = (on: string | undefined) =>
		(on === startDevice && dialog?.baseCwd) || (on === focusedDevice ? sessionCwd : "");
	const projects = useProjects(device, [startProject(device), device === focusedDevice ? sessionCwd : ""]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: an opening sets the start values.
	useEffect(() => {
		if (!dialog) return;
		setDevice(startDevice);
		setProject(startProject(startDevice));
		setPrompt(dialog.prompt ?? "");
		setFiles([]);
		setWorktree(true);
		setName(dialog.name ? worktreeSlug(dialog.name) : "");
		setBase("HEAD");
		setRef("");
		setSparse("");
		setDraftOpen(false);
		let live = true;
		void Promise.resolve()
			.then(() => window.omp.prefs.get(WORKTREE_BRANCH_PREFIX_PREF))
			.then(
				stored => live && setBranchPrefix(worktreeBranchPrefix(stored)),
				() => undefined,
			);
		return () => {
			live = false;
		};
	}, [dialog]);

	const repoCwd = dialog && worktree && rpc ? project : "";
	useEffect(() => {
		setPresets([]);
		setDraft(null);
		setBranches([]);
		if (!repoCwd || !rpc) return;
		let live = true;
		rpc.worktreePrefetch(repoCwd).catch(() => undefined);
		void Promise.allSettled([
			rpc.worktreeSparsePresets(repoCwd),
			rpc.worktreeSetupDraft(repoCwd),
			rpc.command({ type: "git_branches" }),
		]).then(([presetsRes, draftRes, branchesRes]) => {
			if (!live) return;
			if (presetsRes.status === "fulfilled" && presetsRes.value.success)
				setPresets((presetsRes.value.data as RpcSparsePreset[] | null) ?? []);
			if (draftRes.status === "fulfilled" && draftRes.value.success) {
				const found = draftRes.value.data as RpcSetupDraft | null;
				setDraft(found);
				setDraftText(found?.text ?? "");
			}
			if (branchesRes.status === "fulfilled" && branchesRes.value.success)
				setBranches((branchesRes.value.data as RpcGitBranch[] | null) ?? []);
		});
		return () => {
			live = false;
		};
	}, [repoCwd, rpc]);

	const slug = worktreeSlug(name);
	// A paired computer makes it without a tab of its own open here; this one asks through a tab.
	const canMake = rpc !== null || device !== undefined;
	const nameValid = !name.trim() || (/^[a-z0-9 -]+$/i.test(name) && /^[a-z0-9][a-z0-9-]{0,40}$/.test(slug));
	const baseRef = base === "ref" ? ref.trim() : base;
	const canStart = Boolean(project) && (!worktree || (canMake && nameValid && baseRef !== ""));
	const deviceName = (id: string | undefined) =>
		id === undefined ? t("newTask.thisComputer") : (hosts?.find(h => h.deviceId === id)?.name ?? id);

	const submit = () => {
		if (!canStart) return;
		startNewTask(
			{
				baseCwd: project,
				...(device === undefined ? {} : { device }),
				worktree,
				name: name.trim(),
				baseRef,
				...(branchPrefix ? { branchPrefix } : {}),
				...(dialog?.branch ? { branch: dialog.branch } : {}),
				...(sparse ? { sparse } : {}),
				prompt: prompt.trim(),
				files,
			},
			rpc,
		);
		close();
	};

	const suggest = () =>
		rpc &&
		prompt.trim() &&
		suggestAction.run(t("newTask.noSuggestion"), async () => {
			const res = await rpc.worktreeNameSuggest(prompt.trim());
			const title = res.success ? (res.data as { title?: string | null } | null)?.title : null;
			const suggested = title ? worktreeSlug(title) : "";
			if (suggested) setName(suggested);
			else toast({ variant: "info", message: t("newTask.noSuggestion") });
		});

	const saveDraft = () =>
		rpc &&
		draft &&
		draftAction.run(null, async () => {
			try {
				requireRpc(await rpc.worktreeSetupSave(project, draftText));
				toast({ variant: "success", message: t("newTask.setupSaved", { script: draft.script }) });
				setDraft(null);
			} catch (error) {
				toastError({
					title: t("newTask.setupSaveFailed"),
					error: inlineFailure(error, t("newTask.setupSaveFailed")),
				});
			}
		});

	const addFiles = (list: FileList | null) => list?.length && setFiles(prev => [...prev, ...Array.from(list)]);
	const onDrop = (e: DragEvent) => {
		if (e.dataTransfer.files.length === 0) return;
		e.preventDefault();
		addFiles(e.dataTransfer.files);
	};

	const deviceOptions = [
		{ value: LOCAL, label: t("newTask.thisComputer") },
		...(hosts ?? [])
			.filter(h => h.state === "online" || h.deviceId === device)
			.map(h => ({ value: h.deviceId, label: h.name })),
	];

	return (
		<Modal
			footer={
				<DialogFooterActions
					onCancel={close}
					submitLabel={t("worktree.submit")}
					submitProps={{
						type: "submit",
						form: formId,
						disabled: !canStart,
						disabledReason:
							worktree && !canMake ? t("newTask.noTabThere", { device: deviceName(device) }) : undefined,
					}}
				/>
			}
			onClose={close}
			open={dialog !== null}
			size="md"
			title={t("worktree.title")}
		>
			<form
				className="flex flex-col gap-3"
				data-new-task-sheet
				id={formId}
				onSubmit={e => {
					e.preventDefault();
					submit();
				}}
			>
				{deviceOptions.length > 1 && (
					<Select
						data-new-task-device
						label={t("newTask.device")}
						onChange={e => {
							const next = e.target.value || undefined;
							setDevice(next);
							setProject(startProject(next));
						}}
						options={deviceOptions}
						value={device ?? LOCAL}
					/>
				)}
				<div className="flex items-end gap-2">
					<div className="min-w-0 flex-1">
						<Select
							data-new-task-project
							label={t("newTask.project")}
							onChange={e => setProject(e.target.value)}
							options={[...(project && !projects.includes(project) ? [project] : []), ...projects].map(cwd => ({
								value: cwd,
								label: nameOfBot(cwd, device) ?? `${basename(cwd)} — ${cwd}`,
							}))}
							value={project}
						/>
					</div>
					<Button
						onClick={() =>
							void pickWorkspaceDirectory({ device })
								.then(f => f && setProject(f))
								.catch(() => undefined)
						}
						type="button"
						variant="secondary"
					>
						{t("newTask.chooseFolder")}
					</Button>
				</div>
				<TextArea
					autoGrow
					data-new-task-prompt
					label={t("newTask.prompt")}
					onChange={e => setPrompt(e.target.value)}
					onDragOver={e => {
						if (e.dataTransfer.types.includes("Files")) e.preventDefault();
					}}
					onDrop={onDrop}
					placeholder={t("newTask.promptPlaceholder")}
					rows={3}
					value={prompt}
				/>
				<div
					className="flex flex-wrap items-center gap-1.5"
					style={{ "--hit-gap-x": "6px", "--hit-gap-y": "12px" } as CSSProperties}
				>
					<Button
						icon={<Paperclip />}
						onClick={() => fileInput.current?.click()}
						size="sm"
						type="button"
						variant="ghost"
					>
						{t("newTask.attach")}
					</Button>
					<input
						className="hidden"
						multiple
						onChange={e => {
							addFiles(e.target.files);
							e.target.value = "";
						}}
						ref={fileInput}
						type="file"
					/>
					{files.map((file, at) => (
						<Chip
							key={`${file.name}:${at}`}
							onRemove={() => setFiles(prev => prev.filter((_, i) => i !== at))}
							removeLabel={t("newTask.removeFile", { name: file.name })}
						>
							{file.name}
						</Chip>
					))}
				</div>
				<label className={CHECK_ROW} data-check-label>
					<Checkbox checked={worktree} data-new-task-worktree onChange={e => setWorktree(e.target.checked)} />
					{t("newTask.ownWorktree")}
				</label>
				<Collapse open={worktree}>
					<div className="flex flex-col gap-3 pl-6">
						<div className="flex items-end gap-2" style={{ "--hit-gap-x": "8px" } as CSSProperties}>
							<div className="min-w-0 flex-1">
								<Input
									label={t("worktree.nameLabel")}
									maxLength={41}
									onChange={e => setName(e.target.value)}
									placeholder={t("newTask.namePlaceholder")}
									value={name}
								/>
							</div>
							<AutoTitleButton
								onClick={() => void suggest()}
								pending={suggestAction.busy}
								unavailableReason={prompt.trim() ? undefined : t("newTask.suggestNeedsPrompt")}
							/>
						</div>
						{(dialog?.branch || name.trim()) && nameValid && (
							<p className="text-sc-sm text-(--sc-text-muted)" data-worktree-branch>
								{t("worktree.branchPreview", {
									branch: dialog?.branch || `${branchPrefix ?? GUI_WORKTREE_BRANCH_PREFIX}${slug}`,
								})}
							</p>
						)}
						{!nameValid && (
							<p className="text-sc-sm text-(--sc-danger)" role="alert">
								{t("worktree.invalidName")}
							</p>
						)}
						<fieldset className="flex flex-col gap-1.5" data-worktree-base>
							<FieldLabel as="legend">{t("worktree.baseLabel")}</FieldLabel>
							{(["HEAD", "default", "ref"] as const).map(value => (
								<label className={CHECK_ROW} data-check-label key={value}>
									<Radio checked={base === value} name="worktree-base" onChange={() => setBase(value)} />
									{t(BASE_KEYS[value])}
								</label>
							))}
							{base === "ref" && (
								<>
									<Input
										aria-label={t("newTask.baseRef")}
										list={branchListId}
										onChange={e => setRef(e.target.value)}
										placeholder="origin/main"
										value={ref}
									/>
									<datalist id={branchListId}>
										{branches.map(b => (
											<option key={b.name} value={b.name} />
										))}
									</datalist>
								</>
							)}
							<p className="text-sc-sm text-(--sc-text-secondary)">{t("worktree.baseScope")}</p>
						</fieldset>
						{presets.length > 0 && (
							<Select
								data-new-task-sparse
								hint={t("newTask.sparseHint")}
								label={t("newTask.sparse")}
								onChange={e => setSparse(e.target.value)}
								options={[
									{ value: "", label: t("newTask.sparseWhole") },
									...presets.map(p => ({ value: p.name, label: `${p.name} (${p.folders.join(", ")})` })),
								]}
								value={sparse}
							/>
						)}
						{draft && (
							<div className="flex flex-col gap-2" data-new-task-setup-draft>
								<p className="text-sc-sm text-(--sc-text-secondary)">
									{t("newTask.setupDraft", { file: draft.file, script: draft.script })}{" "}
									<Button onClick={() => setDraftOpen(v => !v)} size="sm" type="button" variant="ghost">
										{t(draftOpen ? "newTask.setupHide" : "newTask.setupReview")}
									</Button>
								</p>
								<Collapse open={draftOpen}>
									<div className="flex flex-col gap-2">
										<TextArea
											aria-label={draft.script}
											autoGrow
											mono
											onChange={e => setDraftText(e.target.value)}
											value={draftText}
										/>
										<div>
											<Button
												loading={draftAction.busy}
												onClick={() => void saveDraft()}
												size="sm"
												type="button"
												variant="secondary"
											>
												{t("newTask.setupSave", { script: draft.script })}
											</Button>
										</div>
									</div>
								</Collapse>
							</div>
						)}
					</div>
				</Collapse>
			</form>
		</Modal>
	);
}
