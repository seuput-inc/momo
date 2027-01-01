/**
 * A2UI's inputs on the kit. Each writes to the surface's data model through its binding; nothing reaches the agent
 * until a Button's action fires, and only while the card answers (`A2uiViewContext.inert` off). A failed check
 * disables the Button with its first message as the reason, and shows under a field once the person edited it.
 */

import { Check } from "lucide-react";
import { useContext, useEffect, useId, useRef, useState } from "react";
import {
	Button,
	Checkbox,
	Chip,
	FieldShell,
	Input,
	Radio,
	SearchField,
	Select,
	Slider,
	TextArea,
} from "../../../components/common";
import { cx } from "../../format";
import { useT } from "../../i18n";
import { NodeView } from "./NodeView";
import {
	A2uiViewContext,
	checkErrors,
	isNode,
	ModalCloseContext,
	read,
	readText,
	type ViewProps,
	writer,
} from "./props";

/** Past this many options a single choice is a Select instead of a radio group (§2 table). */
const RADIO_MAX = 15;

export function ButtonView({ node, props, inline }: ViewProps & { inline?: boolean }) {
	const t = useT();
	const { inert, sending, primaryId, pressedId, submission, surface } = useContext(A2uiViewContext);
	const closeDialog = useContext(ModalCloseContext);
	const seen = useRef(submission);
	useEffect(() => {
		if (submission === seen.current) return;
		seen.current = submission;
		if (submission?.surfaceId === surface?.id && submission?.sourceComponentId === node.componentId) closeDialog?.();
	}, [submission, surface, node.componentId, closeDialog]);
	const label = isNode(props.child) ? <NodeView inline node={props.child} /> : null;
	if (inline) return label;
	const errors = checkErrors(props);
	const action = typeof props.action === "function" ? (props.action as () => unknown) : undefined;
	const variant =
		props.variant === "primary" && node.componentId === primaryId
			? "primary"
			: props.variant === "borderless"
				? "ghost"
				: "secondary";
	const reason = inert ? (sending ?? t("a2ui.notWaiting")) : errors[0];
	const pressed = node.componentId === pressedId;
	return (
		<Button
			className="self-start"
			wrap
			data-a2ui-action
			data-a2ui-pressed={pressed ? "" : undefined}
			disabled={inert || errors.length > 0 || !action}
			disabledReason={reason}
			icon={pressed ? <Check aria-hidden /> : undefined}
			onClick={() => void Promise.resolve(action?.()).catch(() => undefined)}
			variant={variant}
		>
			{label}
		</Button>
	);
}

/** An edit or leaving a text field empty reveals the first failed check. */
function useShownError<T>(props: Record<string, unknown>) {
	const [touched, setTouched] = useState(false);
	const touch = () => setTouched(true);
	const write = writer<T>(props.value);
	function set(next: T) {
		write?.(next);
		touch();
	}
	return { error: touched ? checkErrors(props)[0] : undefined, set: write ? set : undefined, touch };
}

export function TextFieldView({ props }: ViewProps) {
	const { inert } = useContext(A2uiViewContext);
	const { error, set, touch } = useShownError<string>(props);
	const [focused, setFocused] = useState(false);
	const common = {
		disabled: inert || !set,
		error,
		hint: focused && !error ? checkErrors(props)[0] : undefined,
		onFocus: () => setFocused(true),
		onBlur: () => {
			setFocused(false);
			touch();
		},
		label: readText(props.label),
		placeholder: readText(props.placeholder) || undefined,
		value: readText(props.value),
	};
	if (props.variant === "longText") {
		return <TextArea {...common} onChange={event => set?.(event.target.value)} />;
	}
	const number = props.variant === "number";
	return (
		<Input
			{...common}
			inputMode={number ? "decimal" : undefined}
			onChange={event => set?.(event.target.value)}
			type={number ? "number" : "text"}
		/>
	);
}

export function CheckBoxView({ props }: ViewProps) {
	const { inert } = useContext(A2uiViewContext);
	const { error, set } = useShownError<boolean>(props);
	const id = useId();
	const noteId = `${id}-note`;
	return (
		<FieldShell controlId={id} error={error} noteId={noteId}>
			<label data-check-label className="flex items-center gap-2 text-sc-md">
				<Checkbox
					aria-describedby={error ? noteId : undefined}
					aria-invalid={error ? true : undefined}
					checked={read(props.value) === true}
					disabled={inert || !set}
					id={id}
					onChange={event => set?.(event.target.checked)}
				/>
				{readText(props.label)}
			</label>
		</FieldShell>
	);
}

type DateTimeType = "date" | "time" | "datetime-local";

/** Like web_core's DateTimeInput, keep the supplied calendar date and clock time (HTML inputs have no zone). */
function dateTimeValue(value: unknown, type: DateTimeType): string {
	const raw = readText(value);
	const [date, time] = raw.split(/[Tt]/);
	if (type === "date") return date;
	const clock = (time ?? date).replace(/(?:Z|[+-]\d{2}:?\d{2})$/i, "").replace(/(\.\d{3})\d+$/, "$1");
	return type === "time" ? clock : time ? `${date}T${clock}` : "";
}

export function DateTimeInputView({ props }: ViewProps) {
	const { inert } = useContext(A2uiViewContext);
	const { error, set } = useShownError<string>(props);
	const date = props.enableDate === true;
	const time = props.enableTime === true;
	if (!date && !time) return null;
	const type = date && time ? "datetime-local" : time ? "time" : "date";
	return (
		<Input
			disabled={inert || !set}
			error={error}
			label={readText(props.label) || undefined}
			max={dateTimeValue(props.max, type) || undefined}
			min={dateTimeValue(props.min, type) || undefined}
			onChange={event => set?.(event.target.value)}
			step={time ? "any" : undefined}
			type={type}
			value={dateTimeValue(props.value, type)}
		/>
	);
}

export function SliderView({ props }: ViewProps) {
	const { inert } = useContext(A2uiViewContext);
	const { error, set } = useShownError<number>(props);
	const min = typeof props.min === "number" ? props.min : 0;
	const max = typeof props.max === "number" ? props.max : 100;
	const steps = typeof props.steps === "number" && props.steps > 0 ? props.steps : undefined;
	const value = Number(read(props.value));
	return (
		<Slider
			disabled={inert || !set}
			error={error}
			label={readText(props.label)}
			max={max}
			min={min}
			onChange={next => set?.(next)}
			step={steps ? (max - min) / steps : undefined}
			value={Number.isFinite(value) ? value : min}
		/>
	);
}

interface Option {
	label: string;
	value: string;
}

export function ChoicePickerView({ props }: ViewProps) {
	const { inert } = useContext(A2uiViewContext);
	const groupId = useId();
	const t = useT();
	const { error, set } = useShownError<string[]>(props);
	const [query, setQuery] = useState("");
	const current = read(props.value);
	const selected = Array.isArray(current) ? current.filter(v => typeof v === "string") : [];
	const options: Option[] = (Array.isArray(props.options) ? props.options : []).flatMap(option =>
		typeof option === "object" && option !== null && typeof option.value === "string"
			? [{ label: readText(option.label) || option.value, value: option.value }]
			: [],
	);
	const single = props.variant !== "multipleSelection";
	const term = props.filterable === true ? query.trim().toLowerCase() : "";
	const visible = options.filter(option => option.label.toLowerCase().includes(term));
	const disabled = inert || !set;
	const label = readText(props.label);
	const toggle = (value: string, on: boolean) =>
		set?.(single ? [value] : on ? [...selected, value] : selected.filter(v => v !== value));
	const select = single && props.displayStyle !== "chips" && options.length > RADIO_MAX;
	const labelId = `${groupId}-label`;
	const noteId = `${groupId}-note`;
	return (
		<FieldShell error={error} label={label || undefined} labelId={labelId} noteId={noteId}>
			{props.filterable === true && (
				<div className="mb-2">
					<SearchField
						disabled={disabled}
						label={t("a2ui.filterOptions")}
						onValueChange={setQuery}
						placeholder={t("a2ui.filterOptions")}
						value={query}
					/>
				</div>
			)}
			{select ? (
				<Select
					aria-describedby={error ? noteId : undefined}
					aria-invalid={error ? true : undefined}
					aria-labelledby={label ? labelId : undefined}
					disabled={disabled}
					onChange={event => toggle(event.target.value, true)}
					options={visible}
					value={selected[0] ?? ""}
				>
					{!visible.some(option => option.value === (selected[0] ?? "")) && (
						<option hidden value={selected[0] ?? ""}>
							{options.find(option => option.value === selected[0])?.label}
						</option>
					)}
				</Select>
			) : (
				<div
					aria-describedby={error ? noteId : undefined}
					aria-invalid={error ? true : undefined}
					aria-labelledby={label ? labelId : undefined}
					data-a2ui-choices={props.displayStyle === "chips" ? "chips" : "rows"}
					className={
						props.displayStyle === "chips"
							? "flex flex-wrap gap-1.5 tabular-nums"
							: "flex flex-col gap-1.5 tabular-nums"
					}
					role={single && props.displayStyle !== "chips" ? "radiogroup" : "group"}
				>
					{visible.map(option => {
						const on = selected.includes(option.value);
						if (props.displayStyle === "chips") {
							return (
								<Chip
									disabled={disabled}
									key={option.value}
									onPressedChange={pressed => toggle(option.value, pressed)}
									pressed={on}
								>
									{option.label}
								</Chip>
							);
						}
						const Control = single ? Radio : Checkbox;
						return (
							<label
								data-check-label
								className={cx(
									"flex min-h-(--sc-control-sm) items-center gap-2 rounded-(--sc-radius-sm) px-2 py-1 text-sc-md wrap-anywhere",
									on && "bg-(--sc-accent-soft) text-(--sc-accent-on-soft)",
									!disabled && "cursor-pointer",
									!on && !disabled && "hover:bg-(--sc-hover)",
								)}
								key={option.value}
							>
								<Control
									checked={on}
									disabled={disabled}
									name={single ? groupId : undefined}
									onChange={event => toggle(option.value, event.target.checked)}
								/>
								{option.label}
							</label>
						);
					})}
				</div>
			)}
			{term && !visible.length && (
				<p className="text-sc-sm text-(--sc-text-muted)" role="status">
					{t("a2ui.noMatchingOptions")}
				</p>
			)}
		</FieldShell>
	);
}
