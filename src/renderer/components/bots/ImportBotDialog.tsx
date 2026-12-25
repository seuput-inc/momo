/**
 * Import from another app (Orca's `ImportBotDialog.tsx`, `ImportBotSourceList.tsx:59-110`, `bot-import.ts:1-129`):
 * the bots of OpenClaw, Hermes and OpenBot found on this computer or a paired one, or "Another app…", whose bot first saves itself as
 * files (the prompt to paste, copied here) and whose folder the owner then picks. Create makes a new bot whose first
 * turn reads that folder and sets itself up from it: no parser, the bot reads the files. Keys and logins stay behind.
 * "From a bot file" reads an Momo bot package (`sharing/bot-package-archive.ts`, `BOT_PACKAGE_SUFFIX`) and makes
 * the bot it holds at once.
 */
import { ArrowRight, FileUp, FolderOpen, PackageOpen } from "lucide-react";
import { useEffect, useId, useState } from "react";
import type { BotImportSource } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { pickWorkspaceDirectory } from "../../lib/workspace-dirs";
import { useBotsStore } from "../../stores/bots";
import { usePairedHosts } from "../../stores/remote";
import { toast } from "../../stores/toast";
import { Button, CopyButton, Input, PathText, Radio, Select, Spinner } from "../common";
import { BotAvatar } from "./BotAvatar";
import { ChoiceLabel, FormDialog, failureText, RowIcon, useFormAction } from "./bot-kit";
import { type BotImportPick, createBot } from "./bot-launch";
import { freeBotName } from "./bot-view";

const OTHER = "other";

/** What the owner pastes into the old bot when its app is not found on this computer. */
const IMPORT_EXPORT_PROMPT =
	"Save who you are, what you remember and your skills as plain files in a new folder named <your name>-export in my Downloads folder: SOUL.md (who you are and how you work), MEMORY.md (one fact per line), and skills/<name>/SKILL.md for each skill. Leave out keys, tokens and passwords. Reply with the folder's path.";

export function ImportBotDialog({ onClose }: { onClose: () => void }) {
	const t = useT();
	const group = useId();
	const hosts = usePairedHosts().filter(host => host.state === "online");
	const [device, setDevice] = useState<string>();
	const bots = useBotsStore(s => s.state.bots).filter(bot => bot.device === device);
	const command = useBotsStore(s => s.command);
	const hostName = hosts.find(host => host.deviceId === device)?.name;
	const [sources, setSources] = useState<BotImportSource[] | null>(null);
	const [picked, setPicked] = useState<string | null>(null);
	const [otherFolder, setOtherFolder] = useState("");
	const [name, setName] = useState("");
	const { busy, error, setError, run } = useFormAction();

	useEffect(() => {
		let live = true;
		setSources(null);
		setPicked(null);
		window.omp.bots
			.importSources(device)
			.then(found => {
				if (!live) return;
				setSources(found.sources);
				const first = found.sources[0];
				if (first) {
					setPicked(first.folder);
					setName(
						freeBotName(
							first.name,
							useBotsStore.getState().state.bots.filter(bot => bot.device === device),
						),
					);
				} else setPicked(OTHER);
			})
			.catch(() => {
				if (!live) return;
				setSources([]);
				setPicked(OTHER);
			});
		return () => {
			live = false;
		};
	}, [device]);

	const source: BotImportPick | null =
		picked === OTHER
			? otherFolder.trim()
				? { app: "other", folder: otherFolder.trim(), name: name.trim() || otherFolder.trim() }
				: null
			: (sources?.find(found => found.folder === picked) ?? null);

	const submit = () => {
		if (!source || !name.trim()) return;
		void run(async () => {
			await createBot({ name, importFrom: source, ...(device ? { device } : {}) });
			onClose();
		});
	};

	// A bot package file: the core makes the bot it holds (its name made unique) and the dialog closes.
	const importFile = () => {
		setError(null);
		window.omp.bots.pickPackage(t("bots.settings.packageType")).then(
			selectionId => {
				if (selectionId)
					void run(async () => {
						await command({ action: "importPackage", selectionId, ...(device ? { device } : {}) });
						toast({ variant: "success", message: t("bots.import.fileDone") });
						onClose();
					});
			},
			(failure: unknown) => setError(failureText(failure)),
		);
	};

	return (
		<FormDialog
			busy={busy}
			disabled={!source || !name.trim()}
			disabledReason={!source ? t("bots.import.pickFirst") : undefined}
			error={error}
			formProps={{ "data-bot-import": true }}
			onClose={onClose}
			onSubmit={submit}
			submitLabel={name.trim() ? t("bots.import.createNamed", { name: name.trim() }) : t("bots.new.create")}
			title={t("bots.import.title")}
		>
			<div aria-hidden className="flex items-center justify-center gap-3 py-1">
				<BotAvatar bot={{ name: source?.name ?? "?" }} size={40} />
				<ArrowRight className="size-(--sc-icon-md) text-(--sc-text-muted)" />
				<BotAvatar bot={{ name: name || "?" }} size={40} />
			</div>
			{hosts.length > 0 && (
				<Select
					disabled={busy}
					label={t("bots.import.on")}
					onChange={event => {
						setDevice(event.target.value || undefined);
						setOtherFolder("");
					}}
					options={[
						{ value: "", label: t("bots.settings.thisComputer") },
						...hosts.map(host => ({ value: host.deviceId, label: host.name })),
					]}
					value={device ?? ""}
				/>
			)}
			<fieldset className="flex flex-col gap-1">
				<legend className="mb-1 text-sc-sm font-medium text-(--sc-text)">
					{sources === null ? (
						<span className="inline-flex items-center gap-2">
							<Spinner size="sm" />
							{hostName ? t("bots.import.lookingOn", { device: hostName }) : t("bots.import.looking")}
						</span>
					) : (
						t("bots.import.found", { count: sources.length })
					)}
				</legend>
				{(sources ?? []).map(found => (
					<ChoiceLabel
						control={
							<Radio
								checked={picked === found.folder}
								name={group}
								onChange={() => {
									setPicked(found.folder);
									setName(freeBotName(found.name, bots));
								}}
							/>
						}
						detail={<PathText className="text-sc-xs text-(--sc-text-muted)" path={found.folder} />}
						key={found.folder}
						leading={<RowIcon className="shrink-0 text-(--sc-text-muted)" icon={PackageOpen} />}
						title={
							<>
								{found.name}
								<span className="text-(--sc-text-muted)"> · {t(`bots.import.app.${found.app}`)}</span>
							</>
						}
					/>
				))}
				<ChoiceLabel
					control={<Radio checked={picked === OTHER} name={group} onChange={() => setPicked(OTHER)} />}
					detail={t("bots.import.otherHint")}
					title={t("bots.import.other")}
					wrap
				/>
			</fieldset>
			<div className="flex items-center gap-2" data-bot-import-file>
				<span className="min-w-0 flex-1 text-sc-xs text-(--sc-text-muted)">{t("bots.import.fileHint")}</span>
				<Button disabled={busy} icon={<FileUp />} onClick={importFile} size="sm" type="button" variant="secondary">
					{t("bots.import.file")}
				</Button>
			</div>
			{picked === OTHER && (
				<div className="flex flex-col gap-2 rounded-(--sc-radius-md) border border-(--sc-line) p-3">
					<p className="text-sc-sm text-(--sc-text)">{t("bots.import.exportStep")}</p>
					<div className="flex items-start gap-2">
						<p className="min-w-0 flex-1 font-mono text-sc-xs text-(--sc-text-muted)">{IMPORT_EXPORT_PROMPT}</p>
						<CopyButton label={t("bots.import.copyPrompt")} text={IMPORT_EXPORT_PROMPT} />
					</div>
					<div className="flex items-end gap-2">
						<Input
							className="min-w-0 flex-1"
							label={t("bots.import.folder")}
							mono
							onChange={event => setOtherFolder(event.target.value)}
							placeholder="~/Downloads/<name>-export"
							value={otherFolder}
						/>
						<Button
							icon={<FolderOpen />}
							onClick={() => {
								pickWorkspaceDirectory(device ? { device } : undefined)
									.then(folder => {
										if (folder) setOtherFolder(folder);
									})
									.catch(() => {});
							}}
							type="button"
							variant="secondary"
						>
							{t("bots.import.pickFolder")}
						</Button>
					</div>
				</div>
			)}
			<Input
				label={t("bots.import.name")}
				maxLength={80}
				onChange={event => setName(event.target.value)}
				placeholder={t("bots.import.namePlaceholder")}
				value={name}
			/>
			<p className="text-sc-md text-(--sc-text-muted)">{t("bots.import.keysStay")}</p>
		</FormDialog>
	);
}
