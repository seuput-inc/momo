/**
 * Settings › Keyboard's file actions (unit 12, Orca's N02 `KeybindingsFileActions.tsx` and
 * `KeybindingFileDiagnostics.tsx`, MIT, adapted): save this computer's own shortcuts to a file and open one, from
 * another computer or edited by hand. Opening shows what would change and what in the file is wrong before anything
 * applies (lib/keymap-file.ts); an entry with an error is left out, never half-applied.
 */
import { FileDown, FileUp } from "lucide-react";
import { useState } from "react";
import { useT } from "../../lib/i18n";
import { chordOwner, formatChord, type KeymapOverrides } from "../../lib/keymap";
import {
	KEYMAP_FILE_MAX_BYTES,
	KEYMAP_FILE_NAME,
	type KeymapFileDiagnostic,
	type KeymapFileRead,
	keymapFileText,
	readKeymapFile,
} from "../../lib/keymap-file";
import { THIS_COMPUTER_TAB } from "../../lib/local-files";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, Modal } from "../common";

/** A file read to a preview: its text, and the shortcuts its changes were measured against. */
type Opened = Extract<KeymapFileRead, { ok: true }> & { file: string; text: string; base: KeymapOverrides };

/** UTF-8 text as base64, the form the save dialog writes (`system.saveImage`, which saves any file type). */
function base64(text: string): string {
	let binary = "";
	for (const byte of new TextEncoder().encode(text)) binary += String.fromCharCode(byte);
	return btoa(binary);
}

export function KeymapFileActions() {
	const t = useT();
	const [opened, setOpened] = useState<Opened | null>(null);
	const label = (id: string) => {
		const owner = chordOwner(id);
		return owner ? t(owner.labelKey) : id;
	};
	const chords = (list: string[] | null) =>
		list ? list.map(chord => formatChord(chord)).join(" / ") : t("hotkeys.file.default");

	const save = async () => {
		try {
			const text = keymapFileText(useUiStore.getState().keymapOverrides);
			const outcome: { saved: boolean; error?: string } = await window.omp.system.saveImage(
				KEYMAP_FILE_NAME,
				"application/json",
				base64(text),
			);
			if (outcome.error) throw new Error(outcome.error);
			if (outcome.saved) toast({ variant: "success", message: t("hotkeys.file.saved") });
		} catch (error) {
			toastError({ title: t("hotkeys.file.saveFailed"), error });
		}
	};

	const open = async () => {
		try {
			const picked = await window.omp.system.showOpenDialog([{ name: "JSON", extensions: ["json"] }]);
			const file = Array.isArray(picked) ? picked[0] : undefined;
			if (typeof file !== "string") return;
			// The file was picked on this computer: read here even while the window shows a paired computer's tab.
			const read = await window.omp.fs.read(file, KEYMAP_FILE_MAX_BYTES, THIS_COMPUTER_TAB);
			if (!read.ok || read.binary || read.truncated) throw new Error(read.error ?? t("hotkeys.file.notKeymap"));
			const base = useUiStore.getState().keymapOverrides;
			const result = readKeymapFile(read.content, base);
			if (!result.ok) throw new Error(t(`hotkeys.file.${result.reason}`));
			setOpened({ ...result, file, text: read.content, base });
		} catch (error) {
			toastError({ title: t("hotkeys.file.openFailed"), error });
		}
	};

	const apply = (shown: Opened) => {
		// The shortcuts changed after the preview (another window, the shortcut editor): show what replacing them now
		// changes before anything is replaced, so no change the person did not see is dropped.
		const current = useUiStore.getState().keymapOverrides;
		if (current !== shown.base) {
			const again = readKeymapFile(shown.text, current);
			if (again.ok) setOpened({ ...again, file: shown.file, text: shown.text, base: current });
			return;
		}
		useUiStore.getState().resetKeymapOverrides(shown.table);
		setOpened(null);
		toast({ variant: "success", message: t("hotkeys.file.applied") });
	};

	const diagnostic = (entry: KeymapFileDiagnostic): string => {
		switch (entry.code) {
			case "unknownKey":
				return t("hotkeys.file.unknownKey", { key: entry.key });
			case "unknownAction":
				return t("hotkeys.file.unknownAction", { action: entry.actionId });
			case "notList":
				return t("hotkeys.file.notList", { action: label(entry.actionId) });
			case "invalidChord":
				return t("hotkeys.file.invalidChord", { action: label(entry.actionId), chord: entry.chord });
			case "conflict":
				return t("hotkeys.file.conflict", {
					chord: formatChord(entry.chord),
					actions: entry.actionIds.map(label).join(", "),
				});
			case "shadow":
				return t("hotkeys.file.shadow", {
					chord: formatChord(entry.chord),
					action: label(entry.actionIds[0] ?? ""),
					other: label(entry.actionIds[1] ?? ""),
				});
		}
	};

	return (
		<>
			<Button icon={<FileDown />} onClick={() => void save()} size="sm" variant="secondary">
				{t("hotkeys.file.save")}
			</Button>
			<Button icon={<FileUp />} onClick={() => void open()} size="sm" variant="secondary">
				{t("hotkeys.file.open")}
			</Button>
			<Modal
				footer={
					<>
						<Button onClick={() => setOpened(null)} variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button
							disabled={!opened || opened.changes.length === 0}
							onClick={() => opened && apply(opened)}
							variant="primary"
						>
							{t("hotkeys.file.apply")}
						</Button>
					</>
				}
				onClose={() => setOpened(null)}
				open={opened !== null}
				title={t("hotkeys.file.previewTitle")}
			>
				<div className="mb-2 text-sc-sm text-(--sc-text-muted)">{opened?.file}</div>
				{opened && (
					<div className="flex flex-col gap-3 text-sc-sm" data-keymap-file-preview>
						{opened.changes.length === 0 ? (
							<p className="text-(--sc-text-muted)">{t("hotkeys.file.noChanges")}</p>
						) : (
							<ul className="flex flex-col gap-1" data-keymap-file-changes>
								{opened.changes.map(change => (
									<li className="flex flex-wrap justify-between gap-2" key={change.actionId}>
										<span className="text-(--sc-text)">{label(change.actionId)}</span>
										<span className="text-(--sc-text-muted)">
											{chords(change.from)} → {chords(change.to)}
										</span>
									</li>
								))}
							</ul>
						)}
						{opened.diagnostics.length > 0 && (
							<ul className="flex flex-col gap-1" data-keymap-file-diagnostics>
								{opened.diagnostics.map((entry, index) => (
									<li
										className={entry.severity === "error" ? "text-(--sc-danger)" : "text-(--sc-warning)"}
										data-severity={entry.severity}
										key={`${index}:${entry.code}`}
									>
										{diagnostic(entry)}
									</li>
								))}
							</ul>
						)}
					</div>
				)}
			</Modal>
		</>
	);
}
