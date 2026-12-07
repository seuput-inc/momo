import { Plus, X } from "lucide-react";
import { Fragment, useState } from "react";
import { useT } from "../../../lib/i18n";
import { Button, IconButton, Input, Select } from "../../common";
import { ModelValueSelect } from "../ModelValueSelect";

type Primitive = string | number | boolean;

export interface RecordKvEditorProps {
	value: Record<string, unknown>;
	onCommit: (value: Record<string, unknown>) => void;
	disabled?: boolean;
	valueOptions?: { value: string; label: string }[];
	valueKind?: "model";
	keyPlaceholder?: string;
	valuePlaceholder?: string;
	maskValues?: boolean;
}

function toPrimitive(input: string): Primitive {
	if (input === "true") return true;
	if (input === "false") return false;
	const n = Number(input);
	return input.trim() !== "" && Number.isFinite(n) ? n : input;
}

export function RecordKvEditor({
	value,
	onCommit,
	disabled,
	valueOptions,
	valueKind,
	keyPlaceholder,
	valuePlaceholder,
	maskValues,
}: RecordKvEditorProps) {
	const t = useT();
	const entries = Object.entries(value);
	const [collision, setCollision] = useState<{ row: string; typed: string } | null>(null);

	const setEntry = (index: number, key: string, val: Primitive) =>
		onCommit(Object.fromEntries(entries.map(([k, v], i) => (i === index ? [key, val] : [k, v]))));

	const removeEntry = (index: number) => {
		setCollision(null);
		onCommit(Object.fromEntries(entries.filter((_, i) => i !== index)));
	};

	const addEntry = () => {
		let n = entries.length + 1;
		while (`key${n}` in value) n += 1;
		setCollision(null);
		onCommit({ ...value, [`key${n}`]: valueOptions ? valueOptions[0].value : "" });
	};

	return (
		<div className="flex w-full flex-col gap-1">
			{entries.map(([k, v], index) => (
				<Fragment key={k}>
					<div className="flex items-center gap-2">
						<div className="w-[45%] shrink-0">
							<Input
								aria-invalid={collision?.row === k || undefined}
								aria-label={keyPlaceholder ?? t("settings.editors.kvKey")}
								className={collision?.row === k ? "border-(--sc-danger) focus:border-(--sc-danger)" : undefined}
								controlSize="sm"
								defaultValue={k}
								disabled={disabled}
								mono
								onBlur={e => {
									const nk = e.target.value.trim();
									if (!nk || nk === k) return;
									if (entries.some(([other], i) => i !== index && other === nk)) {
										setCollision({ row: k, typed: nk });
										return;
									}
									setCollision(null);
									setEntry(index, nk, v as Primitive);
								}}
								onChange={() => {}}
								placeholder={keyPlaceholder ?? t("settings.editors.kvKey")}
								spellCheck={false}
							/>
						</div>
						<div className="min-w-0 flex-1">
							{valueKind === "model" ? (
								<ModelValueSelect
									disabled={disabled}
									kind="model"
									onCommit={next => setEntry(index, k, next)}
									value={typeof v === "string" ? v : ""}
								/>
							) : valueOptions ? (
								<Select
									aria-label={valuePlaceholder ?? t("settings.editors.kvValue")}
									controlSize="sm"
									disabled={disabled}
									onChange={e => setEntry(index, k, e.target.value)}
									options={valueOptions}
									value={typeof v === "string" ? v : String(v)}
								/>
							) : (
								<Input
									aria-label={valuePlaceholder ?? t("settings.editors.kvValue")}
									controlSize="sm"
									defaultValue={typeof v === "string" ? v : String(v)}
									disabled={disabled}
									onBlur={e => {
										const nv = toPrimitive(e.target.value);
										if (nv !== v) setEntry(index, k, nv);
									}}
									onChange={() => {}}
									placeholder={valuePlaceholder ?? t("settings.editors.kvValue")}
									spellCheck={false}
									type={maskValues ? "password" : "text"}
								/>
							)}
						</div>
						{!disabled && (
							<IconButton
								className="shrink-0"
								icon={<X />}
								label={k ? t("settings.editors.kvRemoveFor", { key: k }) : t("settings.editors.kvRemove")}
								onClick={() => removeEntry(index)}
								size="sm"
							/>
						)}
					</div>
					{collision?.row === k && (
						<span className="pl-1 text-sc-md text-(--sc-danger)" role="alert">
							{t("settings.editors.kvDuplicateKey", { key: collision.typed })}
						</span>
					)}
				</Fragment>
			))}
			{!disabled && (
				<Button className="w-fit" icon={<Plus />} onClick={addEntry} size="sm" variant="ghost">
					{t("settings.editors.kvAdd")}
				</Button>
			)}
		</div>
	);
}
