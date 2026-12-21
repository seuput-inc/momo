import "./prompt-surface.css";
import type { SurfaceModel } from "@a2ui/web_core";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	type RefObject,
	useEffectEvent,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import type { ExtensionAskDialogQuestion } from "../../../../shared/rpc-types";
import { type ChoiceRequest, choiceSurface, fieldSurface, questionSurface } from "../../../lib/a2ui/prompt-surfaces";
import { SurfaceView } from "../../../lib/a2ui/views/SurfaceView";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";

type Props =
	| { kind: "choices"; request: ChoiceRequest; onPick: (index: number) => void }
	| {
			kind: "ask";
			question: ExtensionAskDialogQuestion;
			labelledBy: string;
			selected: ReadonlySet<string>;
			onSelect: (labels: string[]) => void;
			fromStrip: RefObject<boolean>;
	  }
	| {
			kind: "input" | "custom" | "note";
			label: string;
			placeholder?: string;
			multiline?: boolean;
			autoFocus?: boolean;
			value: string;
			onChange: (value: string) => void;
	  };

export function navigatePrompt(
	event: ReactKeyboardEvent<HTMLElement>,
	step = 0,
	total = 1,
	setStep?: (step: number) => void,
) {
	if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || isImeKeyEvent(event.nativeEvent)) return;
	const target = event.target instanceof HTMLElement ? event.target : null;
	const body = event.currentTarget;
	if (!target) return;
	const row = target.closest<HTMLElement>("[data-choice]");
	const field = body.querySelector<HTMLInputElement | HTMLTextAreaElement>("[data-ask-answer-field]");
	const inField = field !== null && target === field;
	if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
		const next = step + (event.key === "ArrowRight" ? 1 : -1);
		if (!row || next < 0 || next >= total) return;
		event.preventDefault();
		event.stopPropagation();
		setStep?.(next);
		return;
	}
	if ((event.key !== "ArrowDown" && event.key !== "ArrowUp") || (!row && !inField)) return;
	const up = event.key === "ArrowUp";
	if (inField) {
		const start = field.selectionStart ?? 0;
		if (start !== (field.selectionEnd ?? start) || start !== (up ? 0 : field.value.length)) return;
	}
	const rows = Array.from(body.querySelectorAll<HTMLButtonElement>("[data-choice]")).filter(item => !item.disabled);
	const stops: HTMLElement[] = field ? [...rows, field] : rows;
	if (stops.length === 0) return;
	const current = inField ? stops.length - 1 : rows.indexOf(row as HTMLButtonElement);
	const next = stops[current < 0 ? 0 : (current + (up ? -1 : 1) + stops.length) % stops.length];
	event.preventDefault();
	event.stopPropagation();
	next?.focus();
	if (next === field) field.setSelectionRange?.(field.value.length, field.value.length);
}

interface Model {
	surface: SurfaceModel;
	keys?: string[];
}

// A prompt's host needs live changes before a submit (auto-advance, previews, validation
// and shortcuts). Use the local SurfaceModel directly, with no transcript or outbound listener.
export default function PromptSurface(props: Props) {
	const t = useT();
	const host = useRef<HTMLDivElement>(null);
	const tabId = useRuntimeTabId();
	const [model, setModel] = useState<Model>();
	const { kind } = props;
	const request = props.kind === "choices" ? props.request : undefined;
	const question = props.kind === "ask" ? props.question : undefined;
	const field = props.kind === "choices" || props.kind === "ask" ? undefined : props;
	const label = field?.label;
	const placeholder = field?.placeholder;
	const multiline = field?.multiline;
	useLayoutEffect(() => {
		let next: Model;
		if (kind === "choices" && request) next = choiceSurface(request, t);
		else if (kind === "ask" && question) next = questionSurface(question, t);
		else if (kind !== "ask" && kind !== "choices")
			next = { surface: fieldSurface(kind, label ?? "", placeholder, multiline) };
		else return;
		setModel(next);
		return () => next.surface.dispose();
	}, [kind, request, question, label, placeholder, multiline, t]);

	// Listen only to edits, not to a restored step or a custom answer clearing a pick.
	const pick = useEffectEvent((index: number) => {
		if (props.kind === "choices") props.onPick(index);
	});
	const edit = useEffectEvent((value: string | string[] | undefined) => {
		if (props.kind === "ask" && Array.isArray(value)) props.onSelect(value);
		else if (typeof value === "string") field?.onChange(value);
	});
	const selected = props.kind === "ask" ? props.selected : undefined;
	const value = field?.value;
	useLayoutEffect(() => {
		if (!model || model.surface.disposed) return;
		const { surface } = model;
		if (kind === "choices") {
			const sub = surface.onAction.subscribe(({ context }) => {
				if (typeof context.index === "number") pick(context.index);
			});
			return () => sub.unsubscribe();
		}
		const data = surface.dataModel;
		if (selected) data.set("/value", [...selected]);
		else if (value !== undefined && value !== data.get("/value")) data.set("/value", value);
		const sub = data.subscribe<string | string[]>("/value", edit);
		return () => sub.unsubscribe();
	}, [model, kind, selected, value]);

	// SurfaceView mounts its resolver in a layout effect. After that commit, attach
	// the dock's keyboard and accessibility hooks only to this surface's controls.
	const ready = useEffectEvent((root: HTMLElement, keys?: string[]) => {
		const focus = !tabId || useTabsStore.getState().activeTabId === tabId;
		if (field) {
			const control = root.querySelector<HTMLElement>("input, textarea");
			control?.setAttribute("aria-label", field.label);
			if (field.kind === "custom") control?.setAttribute("data-ask-answer-field", "");
			if (focus && field.autoFocus) control?.focus();
			return;
		}
		const rows = root.querySelectorAll("button");
		const group = rows[0]?.parentElement;
		if (!group) return;
		group.setAttribute("data-choice-list", "");
		rows.forEach((row, i) => {
			row.setAttribute("data-choice", keys?.[i] ?? "");
			row.setAttribute("data-number", i < 9 ? String(i + 1) : "·");
			if (props.kind === "ask") row.setAttribute("role", props.question.multi ? "checkbox" : "radio");
		});
		if (props.kind === "ask") {
			group.setAttribute("role", props.question.multi ? "group" : "radiogroup");
			group.setAttribute("aria-labelledby", props.labelledBy);
			if (focus && !props.fromStrip.current) rows[0]?.focus();
			props.fromStrip.current = false;
		}
	});
	useLayoutEffect(() => {
		if (!model) return;
		queueMicrotask(() => {
			if (host.current && !model.surface.disposed) ready(host.current, model.keys);
		});
	}, [model]);
	useLayoutEffect(() => {
		if (!model || !selected) return;
		queueMicrotask(() => {
			if (model.surface.disposed) return;
			host.current?.querySelectorAll("[data-choice]").forEach(row => {
				row.removeAttribute("aria-pressed");
				row.setAttribute("aria-checked", String(selected.has(row.getAttribute("data-choice") ?? "")));
			});
		});
	}, [model, selected]);
	return (
		<div
			data-prompt-surface={kind}
			ref={host}
			onKeyDownCapture={kind === "choices" ? event => navigatePrompt(event) : undefined}
		>
			{model && <SurfaceView inert={false} surface={model.surface} />}
		</div>
	);
}
