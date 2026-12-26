/** Inspect a replay without pulling the lazy surface engine into its caller. */
import { translate } from "../i18n";

export const ENVELOPE_KINDS = ["createSurface", "updateComponents", "updateDataModel", "deleteSurface"] as const;

export function isObject(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The surface an A2UI v1.0 envelope of an allowed kind names, or the reason it is not one. */
export function envelopeTarget(value: unknown): { surfaceId: string; kind: (typeof ENVELOPE_KINDS)[number] } | string {
	if (!isObject(value) || value.version !== "1.0") return translate("a2ui.invalidMessage");
	const kinds = ENVELOPE_KINDS.filter(kind => kind in value);
	const kind = kinds[0];
	if (kinds.length !== 1 || !kind || Object.keys(value).length !== 2) {
		return `a message must hold exactly one of ${ENVELOPE_KINDS.join(", ")}`;
	}
	const body = value[kind];
	if (!isObject(body) || typeof body.surfaceId !== "string") return `${kind} names no surfaceId`;
	return { surfaceId: body.surfaceId, kind };
}
