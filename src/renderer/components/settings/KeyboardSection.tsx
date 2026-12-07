import { Keyboard, Pencil, RotateCcw } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import {
	chordFromEvent,
	chordOwner,
	detectConflicts,
	formatChord,
	formatShortcut,
	KEYMAP_ACTION_BY_ID,
	KEYMAP_ACTIONS,
	type KeymapActionId,
	keymapActionsForGroup,
	platformDefaults,
	reservedChordsForGroup,
} from "../../lib/keymap";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Badge, Button, Card, ConfirmDialog, EmptyState, IconButton, Kbd } from "../common";
import { KeymapFileActions } from "./KeymapFileActions";
import { SettingsRow, SettingsSection } from "./SettingsLayout";

type HotkeyRow = { keys: string; labelKey: string } | { actionId: KeymapActionId };

const remap = (group: Parameters<typeof keymapActionsForGroup>[0]): HotkeyRow[] =>
	keymapActionsForGroup(group).map(action => ({ actionId: action.id }));
const reserved = (group: Parameters<typeof reservedChordsForGroup>[0]): HotkeyRow[] =>
	reservedChordsForGroup(group).map(({ chord: keys, labelKey }) => ({ keys, labelKey }));

const HOTKEY_GROUPS: { id: string; titleKey: string; rows: HotkeyRow[] }[] = [
	{
		id: "input",
		titleKey: "hotkeys.group.input",
		rows: [
			{ keys: "Enter", labelKey: "hotkeys.row.send" },
			{ keys: "⇧Enter", labelKey: "hotkeys.row.newline" },
			{ keys: "-> / =>", labelKey: "hotkeys.row.queueShorthand" },
			{ keys: "!", labelKey: "hotkeys.row.bashMode" },
			{ keys: "$", labelKey: "hotkeys.row.pythonMode" },
			{ keys: "@", labelKey: "hotkeys.row.mention" },
			{ keys: "/", labelKey: "hotkeys.row.commands" },
			{ keys: "↑ / ↓", labelKey: "hotkeys.row.historyNav" },
			...reserved("input"),
		],
	},
	{
		id: "generation",
		titleKey: "hotkeys.group.generation",
		rows: [{ keys: "Esc", labelKey: "hotkeys.row.abort" }, ...remap("generation")],
	},
	{
		id: "view",
		titleKey: "hotkeys.group.view",
		rows: [{ keys: "F6 / ⇧F6", labelKey: "hotkeys.row.regions" }, ...remap("view")],
	},
	{ id: "session", titleKey: "hotkeys.group.session", rows: remap("session") },
	{ id: "native", titleKey: "hotkeys.group.native", rows: reserved("native") },
];

const REVEAL_CLASS =
	"opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:opacity-100";

export function KeyboardSection({ query }: { query: string }) {
	const t = useT();
	const overrides = useUiStore(s => s.keymapOverrides);
	const setKeymapOverride = useUiStore(s => s.setKeymapOverride);
	const resetKeymapOverrides = useUiStore(s => s.resetKeymapOverrides);
	const [capture, setCapture] = useState<{ actionId: KeymapActionId; chord: string | null } | null>(null);
	const [confirmingResetAll, setConfirmingResetAll] = useState(false);

	useEffect(() => {
		if (!capture) return;
		const onCaptureKey = (event: KeyboardEvent) => {
			event.preventDefault();
			event.stopPropagation();
			if (event.key === "Escape") {
				setCapture(null);
				return;
			}
			const chord = chordFromEvent(event);
			if (chord) setCapture(current => (current ? { ...current, chord } : current));
		};
		window.addEventListener("keydown", onCaptureKey, true);
		return () => window.removeEventListener("keydown", onCaptureKey, true);
	}, [capture]);

	const [captureQuery, setCaptureQuery] = useState(query);
	if (captureQuery !== query) {
		setCaptureQuery(query);
		setCapture(null);
	}

	const captureAction = capture ? KEYMAP_ACTION_BY_ID[capture.actionId] : null;
	const captureConflict = useMemo(() => {
		if (!capture?.chord) return null;
		const candidate = { ...overrides, [capture.actionId]: [capture.chord] };
		return detectConflicts(KEYMAP_ACTIONS, candidate).find(conflict => conflict.chord === capture.chord) ?? null;
	}, [capture, overrides]);

	const captureConflictLabel = useMemo(() => {
		if (!capture || !captureConflict) return null;
		const otherId = captureConflict.actionIds.find(id => id !== capture.actionId);
		const other = otherId ? chordOwner(otherId) : undefined;
		const params = { action: other ? t(other.labelKey) : (otherId ?? "") };
		const key =
			other && other.holds !== "action"
				? other.holds === "native"
					? "hotkeys.remap.conflictNative"
					: "hotkeys.remap.conflictInput"
				: captureConflict.kind === "error"
					? "hotkeys.remap.conflictUser"
					: "hotkeys.remap.conflictShadow";
		return t(key, params);
	}, [capture, captureConflict, t]);

	const groups = useMemo(() => {
		const q = query.trim().toLowerCase();
		return HOTKEY_GROUPS.map(group => ({
			...group,
			rows: group.rows
				.map(row => {
					if ("actionId" in row) {
						const action = KEYMAP_ACTION_BY_ID[row.actionId];
						const chords = overrides[action.id] ?? platformDefaults(action);
						return {
							label: t(action.labelKey),
							shortcut: chords.join(" / "),
							display: chords.map(chord => formatChord(chord)).join(" / "),
							actionId: row.actionId,
						};
					}
					return { label: t(row.labelKey), shortcut: row.keys, display: formatShortcut(row.keys), actionId: null };
				})
				.filter(row => !q || row.label.toLowerCase().includes(q) || row.display.toLowerCase().includes(q)),
		})).filter(group => group.rows.length > 0);
	}, [query, t, overrides]);

	const saveCapture = () => {
		if (!capture?.chord || !captureAction || captureConflict?.kind === "error") return;
		setKeymapOverride(capture.actionId, [capture.chord]);
		toast({
			variant: "success",
			message: t("hotkeys.remap.saved", { action: t(captureAction.labelKey), chord: formatChord(capture.chord) }),
		});
		setCapture(null);
	};

	const resetRow = (actionId: KeymapActionId) => {
		setKeymapOverride(actionId, []);
		toast({
			variant: "success",
			message: t("hotkeys.remap.resetDone", { action: t(KEYMAP_ACTION_BY_ID[actionId].labelKey) }),
		});
	};

	return (
		<div>
			<div className="mb-2 flex flex-wrap items-center justify-end gap-2" data-hotkeys-toolbar>
				<KeymapFileActions />
				{Object.keys(overrides).length > 0 && (
					<Button icon={<RotateCcw />} onClick={() => setConfirmingResetAll(true)} size="sm" variant="secondary">
						{t("hotkeys.remap.resetAll")}
					</Button>
				)}
			</div>
			{groups.length === 0 && <EmptyState icon={<Keyboard />} size="sm" title={t("hotkeys.empty")} />}
			{groups.map(group => (
				<SettingsSection id={`keyboard-${group.id}`} key={group.id} title={t(group.titleKey)}>
					{group.rows.map(row => {
						const actionId = row.actionId;
						const hasOverride = actionId ? overrides[actionId] !== undefined : false;
						const capturing = actionId !== null && capture?.actionId === actionId;
						return (
							<SettingsRow
								badge={hasOverride ? <Badge variant="accent">{t("hotkeys.remap.custom")}</Badge> : undefined}
								className="group"
								compactControl
								control={
									<span className="flex items-center justify-end gap-1">
										{actionId && hasOverride && (
											<IconButton
												className={REVEAL_CLASS}
												icon={<RotateCcw />}
												label={t("hotkeys.remap.resetFor", { action: row.label })}
												onClick={() => resetRow(actionId)}
												size="sm"
											/>
										)}
										{actionId && row.shortcut && (
											<IconButton
												className={cx(!capturing && REVEAL_CLASS)}
												icon={<Pencil />}
												label={t("hotkeys.remap.rebindFor", { action: row.label })}
												onClick={() => setCapture({ actionId, chord: null })}
												size="sm"
											/>
										)}
										<span className="ml-1" data-hotkey-action={actionId ?? undefined} data-hotkey-keys="">
											{row.shortcut ? (
												<Kbd shortcut={row.shortcut} />
											) : actionId ? (
												<Button
													aria-label={t("hotkeys.remap.rebindFor", { action: row.label })}
													onClick={() => setCapture({ actionId, chord: null })}
													size="sm"
													variant="secondary"
												>
													{t("hotkeys.unbound")}
												</Button>
											) : (
												<span className="text-sc-xs text-(--sc-text-muted)">{t("hotkeys.unbound")}</span>
											)}
										</span>
									</span>
								}
								footer={
									capturing && captureAction ? (
										<Card className="mt-2 flex flex-col gap-1" padding="sm" surface="2">
											<div className="flex flex-wrap items-center gap-2">
												<span className="min-w-0 flex-1 truncate text-sc-md text-(--sc-text)" role="status">
													{t("hotkeys.remap.rebinding", { action: t(captureAction.labelKey) })}
												</span>
												{capture?.chord ? (
													<Kbd shortcut={capture.chord} />
												) : (
													<span className="text-sc-sm text-(--sc-text-muted)">
														{t("hotkeys.remap.pressChord")}
													</span>
												)}
												<Button onClick={() => setCapture(null)} size="sm" variant="ghost">
													{t("common.cancel")}
												</Button>
												<Button
													disabled={!capture?.chord || captureConflict?.kind === "error"}
													onClick={saveCapture}
													size="sm"
													variant="primary"
												>
													{t("common.save")}
												</Button>
											</div>
											<span className="text-sc-xs text-(--sc-text-muted)">
												{t("hotkeys.remap.captureHint")}
											</span>
											{captureConflictLabel && (
												<span
													className={cx(
														"text-sc-sm",
														captureConflict?.kind === "error"
															? "text-(--sc-danger)"
															: "text-(--sc-warning)",
													)}
													role="alert"
												>
													{captureConflictLabel}
												</span>
											)}
										</Card>
									) : undefined
								}
								id={actionId ? `keyboard-action-${actionId}` : undefined}
								key={actionId ?? row.label}
								label={row.label}
							/>
						);
					})}
				</SettingsSection>
			))}
			<ConfirmDialog
				confirmLabel={t("hotkeys.remap.resetAll")}
				consequence={t("hotkeys.remap.resetAllConfirm")}
				onCancel={() => setConfirmingResetAll(false)}
				onConfirm={() => {
					resetKeymapOverrides();
					setConfirmingResetAll(false);
					setCapture(null);
					toast({ variant: "success", message: t("hotkeys.remap.resetAllDone") });
				}}
				open={confirmingResetAll}
				title={t("hotkeys.remap.resetAllTitle")}
			/>
		</div>
	);
}
