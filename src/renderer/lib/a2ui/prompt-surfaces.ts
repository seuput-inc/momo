/** Local v1.0 surfaces. Only the host chooses component types, bindings and actions.
 * Request text stays literal and no prompt (including a sign-in code) joins the transcript. */
import { ComponentModel, SurfaceModel } from "@a2ui/web_core";
import type { ExtensionAskDialogQuestion, ExtensionUIRequest } from "../../../shared/rpc-types";
import { isApprovalSelect } from "../../../shared/tool-approval";
import { uiLocale } from "../format";
import type { useT } from "../i18n";
import { createA2uiCatalog } from "./catalog";

export type ChoiceRequest = Extract<ExtensionUIRequest, { method: "select" | "confirm" }>;
type Translate = ReturnType<typeof useT>;

function localSurface(id: string, children: string[]) {
	const catalog = createA2uiCatalog(uiLocale());
	const surface = new SurfaceModel(id, catalog);
	const add = (
		id: string,
		type: "Text" | "Button" | "Column" | "ChoicePicker" | "TextField",
		props: Record<string, unknown>,
	) => surface.componentsModel.addComponent(new ComponentModel(id, type, props, catalog));
	// PromptCard already supplies the border and padding for every prompt.
	add("root", "Column", { children });
	return { surface, add };
}

export function choiceSurface(request: ChoiceRequest, t: Translate) {
	if (isApprovalSelect(request)) throw new Error("Tool approvals require ApprovalCard");
	const choices =
		request.method === "confirm"
			? [
					{ key: "approve", text: t("approval.approve") },
					{ key: "deny", text: t("approval.deny") },
				]
			: request.options.map((key, index) => {
					const description = request.optionDetails?.[index]?.description;
					return { key, text: description ? `${key}\n${description}` : key };
				});
	const children = choices.map((_, index) => `option-${index}`);
	const { surface, add } = localSurface(request.method, children);
	choices.forEach(({ text }, index) => {
		const id = children[index];
		const child = `label-${index}`;
		add(child, "Text", { text, weight: 1 });
		add(id, "Button", { child, variant: "borderless", action: { event: { name: "choose", context: { index } } } });
	});
	return { surface, keys: choices.map(choice => choice.key) };
}

/** Chip mode keeps every option a button, including single-choice lists longer than 15. */
export function questionSurface(question: ExtensionAskDialogQuestion, t: Translate) {
	const { surface, add } = localSurface("ask", ["picker"]);
	surface.dataModel.set("/value", question.formField?.checked ?? []);
	const options = question.options.map(({ label, description }, index) => {
		const name = question.recommended === index ? `${label} · ${t("extDialog.ask.recommended")}` : label;
		return { label: description ? `${name}\n${description}` : name, value: label };
	});
	add("picker", "ChoicePicker", {
		displayStyle: "chips",
		variant: question.multi ? "multipleSelection" : "mutuallyExclusive",
		options,
		value: { "@path": "/value" },
	});
	return { surface, keys: options.map(option => option.value) };
}

export function fieldSurface(id: "input" | "custom" | "note", label: string, placeholder?: string, multiline = false) {
	const { surface, add } = localSurface(id, ["field"]);
	surface.dataModel.set("/value", "");
	add("field", "TextField", {
		label,
		...(placeholder ? { placeholder } : {}),
		variant: multiline ? "longText" : "shortText",
		value: { "@path": "/value" },
	});
	return surface;
}
