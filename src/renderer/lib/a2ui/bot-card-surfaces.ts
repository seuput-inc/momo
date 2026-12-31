/** Local v1.0 surfaces. The transcript owns the frame, avatar, disclosure and hide controls.
 * Only fixed event names cross the surface boundary. Targets stay in the owning React component. */
import { A2UI_CATALOG_ID } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import type { useT } from "../i18n";

type Translate = ReturnType<typeof useT>;
type Component = { id: string; component: string; [key: string]: unknown };

function surface(surfaceId: string, components: Component[]) {
	return [{ version: "1.0", createSurface: { surfaceId, catalogId: A2UI_CATALOG_ID, components } }];
}

// A Text is Markdown, including GFM autolinks, path links and TeX. A code span with a
// longer delimiter keeps punctuation in a plain label literal. Expanded answers stay Markdown.
function literal(value: string) {
	if (!/[!-/:-@[-`{-~]/.test(value)) return value;
	const delimiter = "`".repeat(1 + (value.match(/`+/g) ?? []).reduce((max, run) => Math.max(max, run.length), 0));
	return `${delimiter} ${value.replace(/\s+/g, " ")} ${delimiter}`;
}

function caption(id: string, value: string) {
	return { id, component: "Text", variant: "caption", text: literal(value) };
}

function button(id: Action["id"], label: string, variant: "primary" | "default" | "borderless" = "borderless") {
	const child = `${id}_label`;
	return [
		{ id, component: "Button", child, variant, action: { event: { name: id } } },
		{ id: child, component: "Text", text: label },
	];
}

type Action = {
	id: "create" | "open" | "signIn" | "remove" | "more" | "openItem" | "test";
	label: string;
	variant?: "primary" | "default";
};

function frame(
	kind: "botOffers" | "toolsAdded",
	heading: string,
	name: string,
	status: { tone: "success" | "warning" | "neutral"; label: string } | undefined,
	actions: Action[],
	purpose?: string,
) {
	return surface(kind, [
		{
			id: "root",
			component: "Column",
			children: ["header", "name", ...(purpose ? ["purpose"] : []), ...(actions.length ? ["rule", "actions"] : [])],
		},
		{
			id: "header",
			component: "Row",
			justify: "spaceBetween",
			children: status ? ["heading", "status"] : ["heading"],
		},
		caption("heading", heading),
		...(status ? [{ id: "status", component: "Badge", ...status }] : []),
		caption("name", name),
		...(purpose ? [caption("purpose", purpose)] : []),
		...(actions.length
			? [
					{ id: "rule", component: "Divider" },
					{ id: "actions", component: "Row", justify: "end", children: actions.map(action => action.id) },
					...actions.flatMap(({ id, label, variant }) => button(id, label, variant)),
				]
			: []),
	]);
}

export function offerSurface(t: Translate, name: string, purpose: string, created?: string) {
	return frame(
		"botOffers",
		t("chat.botCards.offer.heading"),
		name,
		created ? { tone: "success", label: t("chat.botCards.offer.created") } : undefined,
		[
			created
				? { id: "open", label: t("chat.botCards.offer.open", { name: created }), variant: "default" }
				: { id: "create", label: t("chat.botCards.offer.create"), variant: "primary" },
		],
		purpose,
	);
}

export type ConnectionState =
	"installed" | "signInRequired" | "signingIn" | "connected" | "failed" | "signedIn" | "removed";

export function toolSurface(t: Translate, name: string, state: ConnectionState, oauth = false, detail?: string) {
	const heading = t(oauth ? "extDialog.oauth" : "chat.botCards.tool.added");
	if (state === "removed") return frame("toolsAdded", t("chat.botCards.tool.removed"), name, undefined, []);
	const actions: Action[] = [];
	if (state === "signInRequired" || (oauth && state === "failed"))
		actions.push({ id: "signIn", label: t("chat.botCards.tool.signIn"), variant: "primary" });
	else if (state !== "connected") actions.push({ id: "test", label: t("extDialog.checkConnection") });
	if (!oauth) actions.push({ id: "remove", label: t("chat.botCards.tool.remove") });
	const badge =
		state === "installed"
			? undefined
			: ({
					tone:
						state === "connected"
							? "success"
							: state === "signingIn" || state === "signedIn"
								? "neutral"
								: "warning",
					label: state === "signInRequired" ? t("chat.botCards.tool.signIn") : t(`extDialog.${state}`),
				} as const);
	return frame("toolsAdded", heading, name, badge, actions, detail);
}

export function requestSurface(name: string, device: string, local: boolean) {
	return surface("botRequests", [
		{ id: "root", component: "Row", children: [local ? "open" : "target", ...(device ? ["device"] : [])] },
		...(local ? button("open", name) : [caption("target", name)]),
		...(device ? [caption("device", device)] : []),
	]);
}

export function requestFailure(reason: string) {
	return surface("requestFailure", [{ id: "root", component: "Callout", tone: "danger", body: literal(reason) }]);
}

export function itemSurface(label: string, interactive: boolean) {
	return surface("itemNotes", [
		{ id: "root", component: "Row", children: [interactive ? "openItem" : "title"] },
		...(interactive ? button("openItem", label) : [caption("title", label)]),
	]);
}

export function moreItemsSurface(label: string) {
	return surface("moreItems", [{ id: "root", component: "Row", children: ["more"] }, ...button("more", label)]);
}

export function answerSurface(kind: "botRequests" | "runResults", value: string, expanded: boolean) {
	return surface(kind, [
		{ id: "root", component: "Column", children: ["answer"] },
		expanded ? { id: "answer", component: "Text", text: value } : caption("answer", value),
	]);
}
