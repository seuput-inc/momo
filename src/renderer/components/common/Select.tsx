/**
 * Select — pick one value from a short, fixed list inside a form or settings
 * row. A styled native <select>: the OS popup is accessible and keyboard
 * complete on macOS and Windows for free. Short lists inside phone sheets
 * open in the shared Popover, keeping the native field for form submission,
 * labelling, refs and change events.
 *
 * Use Select for ≤ ~15 static options that need no icons or descriptions.
 * Long, searchable or rich lists (models, sessions, themes) are pickers
 * (Dialog, placement "top"); action lists are menus (MenuButton). Same
 * control scale and border treatment as Input, so mixed rows line up.
 */

import { ChevronDown } from "lucide-react";
import { forwardRef, type ReactNode, type SelectHTMLAttributes, useCallback, useEffect, useState } from "react";
import { currentShellMode } from "../../hooks/use-shell-mode";
import { cx } from "../../lib/format";
import { isImeKeyEvent } from "../../lib/ime";
import { ChoiceList } from "./ChoiceList";
import { FieldShell, type FieldSize, fieldStateClasses, useFieldIds } from "./Input";
import { Popover } from "./Popover";

const SIZE: Record<FieldSize, string> = {
	sm: "h-(--sc-control-sm) pl-2.5 pr-8 text-sc-sm",
	md: "h-(--sc-control-md) pl-3 pr-8 text-sc-md",
	lg: "h-(--sc-control-lg) pl-3 pr-9 text-sc-md",
};

export interface SelectOption {
	value: string;
	label: string;
	disabled?: boolean;
}

export interface SelectProps extends Omit<SelectHTMLAttributes<HTMLSelectElement>, "size"> {
	label?: ReactNode;
	hint?: ReactNode;
	error?: string;
	controlSize?: FieldSize;
	/** Options as data; or pass <option> children. */
	options?: readonly SelectOption[];
}

function usesPhoneList(field: HTMLSelectElement): boolean {
	return (
		currentShellMode() === "phone" &&
		!field.multiple &&
		!field.disabled &&
		field.closest('[data-action-sheet], [data-presentation="sheet"], [data-sheet-placement="bottom"]') !== null &&
		!field.querySelector("optgroup") &&
		field.options.length > 0 &&
		field.options.length <= 15
	);
}

export const Select = forwardRef<HTMLSelectElement, SelectProps>(function Select(
	{ label, hint, error, controlSize = "md", options, className, children, id, ...rest },
	ref,
) {
	const [picker, setPicker] = useState<{ field: HTMLSelectElement; name: string; open: boolean } | null>(null);
	const show = (field: HTMLSelectElement) => {
		const name =
			field.getAttribute("aria-label") ||
			field.labels?.[0]?.textContent ||
			document.getElementById(rest["aria-labelledby"] ?? "")?.textContent ||
			field.selectedOptions?.[0]?.label ||
			"";
		// Touch and WebKit do not always focus a select on a press. The layer restores this exact field.
		field.focus({ preventScroll: true });
		setPicker({ field, name, open: true });
	};
	const close = useCallback(
		() => setPicker(previous => (previous?.open ? { ...previous, open: false } : previous)),
		[],
	);
	useEffect(() => {
		if (rest.disabled) close();
	}, [rest.disabled, close]);
	const field = picker?.field;
	const ids = useFieldIds(id, rest["aria-describedby"], Boolean(error || hint));
	return (
		<FieldShell controlId={ids.controlId} error={error} hint={hint} label={label} noteId={ids.noteId}>
			<span className="relative block">
				<select
					aria-invalid={error ? true : undefined}
					className={cx(
						"w-full min-w-0 truncate tabular-nums cursor-pointer appearance-none rounded-(--sc-radius-md) border bg-(--sc-surface-input) text-(--sc-text) transition-[border-color,box-shadow] duration-(--sc-duration-fast) focus:outline-none focus-visible:outline-none disabled:cursor-not-allowed disabled:opacity-50",
						SIZE[controlSize],
						fieldStateClasses(Boolean(error)),
						className,
					)}
					ref={ref}
					{...rest}
					aria-expanded={picker?.open ?? rest["aria-expanded"]}
					onMouseDown={event => {
						rest.onMouseDown?.(event);
						if (event.button === 0 && usesPhoneList(event.currentTarget)) event.preventDefault();
					}}
					onClick={event => {
						rest.onClick?.(event);
						if (event.defaultPrevented || !usesPhoneList(event.currentTarget)) return;
						event.preventDefault();
						show(event.currentTarget);
					}}
					onKeyDown={event => {
						rest.onKeyDown?.(event);
						if (
							event.defaultPrevented ||
							isImeKeyEvent(event) ||
							!["Enter", " ", "ArrowDown", "ArrowUp"].includes(event.key) ||
							!usesPhoneList(event.currentTarget)
						)
							return;
						event.preventDefault();
						show(event.currentTarget);
					}}
					aria-describedby={ids.describedBy}
					id={ids.controlId}
				>
					{options?.map(option => (
						<option disabled={option.disabled} key={option.value} value={option.value}>
							{option.label}
						</option>
					))}
					{children}
				</select>
				<ChevronDown
					aria-hidden
					className="pointer-events-none absolute top-1/2 right-2.5 size-(--sc-icon-sm) -translate-y-1/2 text-(--sc-text-muted)"
				/>
			</span>
			{picker && field && (
				<Popover
					anchorRef={{ current: field }}
					ariaLabel={picker.name}
					className="w-60 p-1!"
					onClose={close}
					open={picker.open}
					phoneDropdown
				>
					<ChoiceList
						choices={Array.from(field.options)
							.filter(option => !option.hidden)
							.map(option => ({
								key: option.value,
								label: option.label || option.textContent,
								disabled: option.disabled,
							}))}
						mode="single"
						selected={new Set([field.value])}
						onChoose={value => {
							close();
							if (
								field.value === value ||
								field.disabled ||
								!Array.from(field.options).some(
									option => option.value === value && !option.disabled && !option.hidden,
								)
							)
								return;
							field.value = value;
							field.dispatchEvent(new Event("input", { bubbles: true }));
							field.dispatchEvent(new Event("change", { bubbles: true }));
						}}
					/>
				</Popover>
			)}
		</FieldShell>
	);
});
