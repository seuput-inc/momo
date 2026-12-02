/**
 * Settings › Appearance › Terminal (unit 12, Orca's T06 `TerminalSettingsPreview.tsx`, C01 and X02, MIT, adapted):
 * the Terminal panel's text size and colors on this device, with a sample screen that shows them as they change, and
 * whether it draws with the GPU (unit 14, lib/terminal-gpu.ts).
 * Colors come from another terminal: a Ghostty or Kitty config this computer already has, or a file the person
 * picks (one of those, or a Warp theme). An import shows its result in the sample, what moved to stay readable and
 * what it could not take before anything applies (lib/terminal-import.ts); the panel's font face and cursor are the
 * app's own (FT20), so the file's are among the latter.
 */
import { FileUp, Gpu, Palette, RotateCcw, Type } from "lucide-react";
import { type CSSProperties, useEffect, useId, useState, useSyncExternalStore } from "react";
import { useT } from "../../lib/i18n";
import { THIS_COMPUTER_TAB } from "../../lib/local-files";
import {
	setTerminalFontScale,
	setTerminalGpu,
	setTerminalPalette,
	subscribeTerminalAppearance,
	TERMINAL_ANSI_KEYS,
	type TerminalAnsiKey,
	type TerminalPalette,
	terminalFontScale,
	terminalGpuEnabled,
	terminalPalette,
} from "../../lib/terminal-appearance";
import {
	readTerminalFile,
	TERMINAL_CONFIG_PATHS,
	type TerminalImport,
	type TerminalImportSource,
} from "../../lib/terminal-import";
import { FONT_SCALE_MAX, FONT_SCALE_MIN, FONT_SCALE_STEP, fontSizeFor } from "../../lib/terminal-keys";
import { toast, toastError } from "../../stores/toast";
import { Button, type ContextMenuItem, MenuButton, Modal, Select } from "../common";
import { SettingsRow, SettingsSection, SettingsSwitchRow } from "./SettingsLayout";

/** A config is a few kilobytes; a theme file at most tens. */
const IMPORT_MAX_BYTES = 1024 * 1024;

const SCALES = Array.from(
	{ length: (FONT_SCALE_MAX - FONT_SCALE_MIN) / FONT_SCALE_STEP + 1 },
	(_, index) => FONT_SCALE_MIN + index * FONT_SCALE_STEP,
);

/** `--omp-ansi-bright-red` for `brightRed`: the app theme's color where the palette has none. */
function ansiVar(key: TerminalAnsiKey): string {
	return `var(--omp-ansi-${key.replace(/[A-Z]/g, letter => `-${letter.toLowerCase()}`)})`;
}

/** A few lines of a shell session and the sixteen colors, drawn as the panel would. */
export function TerminalPreview({ scale, palette }: { scale: number; palette: TerminalPalette | null }) {
	const color = (key: TerminalAnsiKey) => palette?.ansi[key] ?? ansiVar(key);
	const style: CSSProperties = {
		background: palette?.background ?? "var(--sc-surface-1)",
		color: palette?.foreground ?? "var(--sc-text)",
		fontFamily: "var(--sc-font-mono)",
		fontSize: `${fontSizeFor(scale)}px`,
		lineHeight: 1.35,
	};
	return (
		<div
			aria-hidden="true"
			className="mt-2 overflow-hidden rounded-(--sc-radius-md) border border-(--sc-divider) p-3"
			data-terminal-preview
			style={style}
		>
			<div className="whitespace-pre">
				<span style={{ color: color("green") }}>~/momo</span> <span style={{ color: color("blue") }}>main</span>
				{" $ git status"}
			</div>
			<div className="whitespace-pre">
				{"\tmodified:   "}
				<span style={{ color: color("red") }}>src/app.ts</span>
			</div>
			<div className="whitespace-pre">
				<span style={{ color: color("yellow") }}>warning:</span>
				{" 1 file changed "}
				<span
					style={{ background: palette?.cursor ?? palette?.foreground ?? "var(--sc-text)", color: "transparent" }}
				>
					_
				</span>
			</div>
			<div className="mt-2 flex flex-wrap gap-1">
				{TERMINAL_ANSI_KEYS.map(key => (
					<span className="size-3 rounded-sm" data-ansi={key} key={key} style={{ background: color(key) }} />
				))}
			</div>
		</div>
	);
}

function Swatch({ color }: { color: string }) {
	return (
		<span
			className="inline-block size-3 rounded-sm border border-(--sc-divider) align-middle"
			style={{ background: color }}
		/>
	);
}

interface Pending {
	file: string;
	value: TerminalImport;
}

export function TerminalAppearanceSection() {
	const t = useT();
	const sizeId = useId();
	const scale = useSyncExternalStore(subscribeTerminalAppearance, terminalFontScale, terminalFontScale);
	const palette = useSyncExternalStore(subscribeTerminalAppearance, terminalPalette, terminalPalette);
	const gpu = useSyncExternalStore(subscribeTerminalAppearance, terminalGpuEnabled, terminalGpuEnabled);
	const [found, setFound] = useState<Array<{ source: TerminalImportSource; path: string }>>([]);
	const [pending, setPending] = useState<Pending | null>(null);

	// The Ghostty and Kitty configs this computer has, offered by name; reading a byte is enough to know.
	useEffect(() => {
		let live = true;
		void Promise.all(
			TERMINAL_CONFIG_PATHS.map(entry =>
				Promise.resolve()
					.then(() => window.omp.fs.read(entry.path, 1, THIS_COMPUTER_TAB))
					.then(
						read => (read.ok ? entry : null),
						() => null,
					),
			),
		).then(entries => {
			if (!live) return;
			// One per program: the first of its places that reads.
			const seen = new Set<string>();
			setFound(
				entries.filter((entry): entry is (typeof TERMINAL_CONFIG_PATHS)[number] => {
					if (!entry || seen.has(entry.source)) return false;
					seen.add(entry.source);
					return true;
				}),
			);
		});
		return () => {
			live = false;
		};
	}, []);

	const importFrom = async (file: string) => {
		try {
			// This computer's file (its config, or one picked here), even while the window shows a paired computer's tab.
			const read = await window.omp.fs.read(file, IMPORT_MAX_BYTES, THIS_COMPUTER_TAB);
			if (!read.ok || read.binary || read.truncated) throw new Error(read.error ?? t("settings.terminal.notConfig"));
			const result = readTerminalFile(read.content, file);
			if (!result.ok) throw new Error(t(`settings.terminal.failure.${result.reason}`));
			setPending({ file, value: result.value });
		} catch (error) {
			toastError({ title: t("settings.terminal.importFailed"), error });
		}
	};

	const pickFile = async () => {
		const picked = await window.omp.system.showOpenDialog(undefined, { title: t("settings.terminal.pickTitle") });
		const file = Array.isArray(picked) ? picked[0] : undefined;
		if (typeof file === "string") await importFrom(file);
	};

	const apply = ({ value }: Pending) => {
		if (value.fontScale !== undefined) setTerminalFontScale(value.fontScale);
		if (value.palette) setTerminalPalette(value.palette);
		setPending(null);
		toast({ variant: "success", message: t("settings.terminal.imported") });
	};

	const items: ContextMenuItem[] = [
		...found.map(entry => ({
			id: entry.source,
			icon: FileUp,
			label: t(`settings.terminal.from.${entry.source}`),
			onSelect: () => void importFrom(entry.path),
		})),
		{ id: "file", icon: FileUp, label: t("settings.terminal.fromFile"), onSelect: () => void pickFile() },
		...(palette
			? [
					{
						id: "reset",
						icon: RotateCcw,
						label: t("settings.terminal.useAppColors"),
						separatorBefore: true,
						onSelect: () => setTerminalPalette(null),
					},
				]
			: []),
	];

	const next = pending?.value;
	const role = (name: string) =>
		name === "foreground" || name === "cursor" ? t(`settings.terminal.role.${name}`) : name;

	return (
		<SettingsSection title={t("settings.terminal.title")}>
			<SettingsRow
				control={
					<Select
						id={sizeId}
						onChange={event => setTerminalFontScale(Number(event.target.value))}
						options={SCALES.map(value => ({ value: String(value), label: `${value}%` }))}
						value={String(scale)}
					/>
				}
				htmlFor={sizeId}
				icon={<Type />}
				id="setting-gui-terminalFontScale"
				label={t("settings.terminal.fontScale")}
			/>
			<SettingsRow
				control={
					<MenuButton
						align="end"
						items={items}
						label={t("settings.terminal.import")}
						size="sm"
						variant="secondary"
					>
						{t("settings.terminal.import")}
					</MenuButton>
				}
				description={
					palette ? t("settings.terminal.colorsFrom", { name: palette.name }) : t("settings.terminal.colorsApp")
				}
				footer={<TerminalPreview palette={palette} scale={scale} />}
				icon={<Palette />}
				id="setting-gui-terminalColors"
				label={t("settings.terminal.colors")}
			/>
			{/* Unit 14: where people differ is a driver whose glyphs look wrong; a software GPU is kept off by itself. */}
			<SettingsSwitchRow
				checked={gpu}
				description={t("settings.terminal.gpuDesc")}
				icon={<Gpu />}
				id="setting-gui-terminalGpu"
				label={t("settings.terminal.gpu")}
				onCheckedChange={setTerminalGpu}
			/>
			<Modal
				description={pending?.file}
				footer={
					<>
						<Button onClick={() => setPending(null)} variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button
							disabled={!next || (next.fontScale === undefined && !next.palette)}
							onClick={() => pending && apply(pending)}
							variant="primary"
						>
							{t("settings.terminal.apply")}
						</Button>
					</>
				}
				onClose={() => setPending(null)}
				open={pending !== null}
				title={next ? t(`settings.terminal.previewTitle.${next.source}`) : undefined}
			>
				{next && (
					<div className="flex flex-col gap-3 text-sc-sm" data-terminal-import-preview>
						<TerminalPreview palette={next.palette ?? palette} scale={next.fontScale ?? scale} />
						<ul className="flex flex-col gap-1">
							{next.fontScale !== undefined && (
								<li data-import-change="fontScale">
									{t("settings.terminal.change.fontScale", { from: scale, to: next.fontScale })}
									{next.fontSizeClamped !== undefined &&
										` ${t("settings.terminal.change.clamped", { size: next.fontSizeClamped })}`}
								</li>
							)}
							{next.palette && (
								<li data-import-change="palette">
									{t("settings.terminal.change.palette", { name: next.palette.name })}
								</li>
							)}
							{next.colorsIncomplete && (
								<li className="text-(--sc-warning)">{t("settings.terminal.colorsIncomplete")}</li>
							)}
						</ul>
						{next.adjusted.length > 0 && (
							<div data-import-adjusted>
								<p className="text-(--sc-text-muted)">{t("settings.terminal.adjusted")}</p>
								<ul className="mt-1 flex flex-col gap-1">
									{next.adjusted.map(change => (
										<li className="flex items-center gap-2" key={change.role}>
											<span className="min-w-24">{role(change.role)}</span>
											<Swatch color={change.from} /> {change.from} → <Swatch color={change.to} /> {change.to}
										</li>
									))}
								</ul>
							</div>
						)}
						{next.unsupported.length > 0 && (
							<div data-import-unsupported>
								<p className="text-(--sc-text-muted)">{t("settings.terminal.unsupported")}</p>
								<p className="mt-1 font-mono text-sc-xs">{next.unsupported.join(", ")}</p>
							</div>
						)}
					</div>
				)}
			</Modal>
		</SettingsSection>
	);
}
