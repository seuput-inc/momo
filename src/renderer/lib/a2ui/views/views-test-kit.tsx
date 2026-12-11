/** Mount production A2UI surfaces in linkedom and interact with their controls. */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import catalogDocument from "../../../../../resources/gui-bridge/modes/a2ui-catalog.json";
import { I18nProvider } from "../../i18n";
import { A2uiSession } from "../session";
import { SurfaceView } from "./SurfaceView";

const v = (body: Record<string, unknown>) => ({ version: "1.0", ...body });

export function sessionOf(components: Record<string, unknown>[], data: Record<string, unknown> = {}): A2uiSession {
	const session = new A2uiSession("en-US");
	session.sync([
		{
			id: "c",
			key: "c",
			streaming: false,
			refused: false,
			messages: [
				v({ createSurface: { surfaceId: "s", catalogId: catalogDocument.catalogId } }),
				v({ updateComponents: { surfaceId: "s", components } }),
				v({ updateDataModel: { surfaceId: "s", value: data } }),
			],
		},
	]);
	return session;
}

export async function mounted(
	session: A2uiSession,
	inert: boolean,
	check: (document: Document) => void | Promise<void>,
): Promise<void> {
	const { document, window } = parseHTML("<html><body></body></html>");
	// chart.js reads the theme's tokens; linkedom computes no style, so the chart falls back to the scheme's own.
	const getComputedStyle = () => ({ getPropertyValue: () => "", fontSize: "15px" });
	Object.assign(globalThis, { document, window, getComputedStyle, IS_REACT_ACT_ENVIRONMENT: true });
	const surface = session.surface("s");
	if (!surface) throw new Error("no surface");
	const root = createRoot(document.body as unknown as Element);
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<SurfaceView inert={inert} surface={surface} />
				</I18nProvider>,
			),
		);
		await check(document as unknown as Document);
	} finally {
		await act(async () => root.unmount());
	}
}

/** What typing does to a field: its value set through the prototype setter (React's tracker) and an input event. */
export async function type(input: Element | null, value: string): Promise<void> {
	if (!input) throw new Error("no field");
	await act(async () => {
		Object.assign(input, { attachEvent() {}, detachEvent() {} });
		input.dispatchEvent(new window.Event("focusin", { bubbles: true }));
		let proto: object | null = Object.getPrototypeOf(input);
		let setter: ((next: string) => void) | undefined;
		while (proto && !setter) {
			setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
			proto = Object.getPrototypeOf(proto);
		}
		setter?.call(input, value);
		input.dispatchEvent(new window.Event("input", { bubbles: true }));
		input.dispatchEvent(new window.Event("keyup", { bubbles: true }));
	});
}

export async function click(element: Element | null, checked?: boolean): Promise<void> {
	if (!element) throw new Error("nothing to click");
	await act(async () => {
		if (checked !== undefined) Object.assign(element, { checked });
		element.dispatchEvent(new window.Event("click", { bubbles: true }));
	});
}

/** The kit's Button keeps a disabled one focusable for its reason (`aria-disabled`); a field is plainly disabled. */
export const off = (element: Element | undefined) =>
	(element as HTMLInputElement | undefined)?.disabled === true || element?.getAttribute("aria-disabled") === "true";
export const labelled = (document: Document, text: string) => {
	const label = [...document.querySelectorAll("label")].find(l => l.textContent === text);
	const id = label?.getAttribute("for");
	return id ? document.getElementById(id) : null;
};
