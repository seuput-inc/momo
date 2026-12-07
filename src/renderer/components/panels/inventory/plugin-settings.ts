/** Pure helpers for plugin detail settings: schema normalization, masked-key detection, and value assembly. */

const MASKED_KEY_RE = /key|token|secret|password/i;

function safeJsonParse(input: string): unknown {
	try {
		return JSON.parse(input);
	} catch {
		return input;
	}
}

export const isMaskedSettingKey = (key: string): boolean => MASKED_KEY_RE.test(key);

export type SettingFieldKind = "boolean" | "enum" | "string" | "number" | "stringArray" | "record" | "json";

export interface SettingField {
	key: string;
	kind: SettingFieldKind;
	description?: string;
	secret: boolean;
	options?: readonly string[];
	default?: unknown;
}

const isPlainObject = (v: unknown): v is Record<string, unknown> =>
	v !== null && typeof v === "object" && !Array.isArray(v);

export const isFlatStringArray = (value: unknown): value is string[] =>
	Array.isArray(value) && value.every(item => typeof item === "string");

export const isFlatRecord = (value: unknown): value is Record<string, unknown> =>
	isPlainObject(value) &&
	Object.values(value).every(item => item === null || ["string", "number", "boolean"].includes(typeof item));

interface SchemaEntryView {
	type?: unknown;
	description?: unknown;
	secret?: unknown;
	default?: unknown;
	values?: unknown;
}

function resolveKind(entry: SchemaEntryView | undefined, value: unknown): SettingFieldKind {
	const type = entry?.type;
	if (type === "boolean" || type === "enum" || type === "number" || type === "string") return type;
	if (typeof value === "boolean") return "boolean";
	if (typeof value === "number") return "number";
	if (typeof value === "string" || value === undefined || value === null) return "string";
	if (isFlatStringArray(value)) return "stringArray";
	return isFlatRecord(value) ? "record" : "json";
}

export function parsePluginSettingsSchema(
	schema: unknown,
	values: Record<string, unknown>,
	configuredKeys: readonly string[] = Object.keys(values),
): SettingField[] {
	const entries = isPlainObject(schema) ? schema : {};
	const fields: SettingField[] = [];
	const seen = new Set<string>();
	for (const [key, raw] of Object.entries(entries)) {
		seen.add(key);
		const entry = isPlainObject(raw) ? (raw as SchemaEntryView) : undefined;
		fields.push({
			key,
			kind: resolveKind(entry, values[key]),
			description: typeof entry?.description === "string" ? entry.description : undefined,
			secret: entry?.secret === true || isMaskedSettingKey(key),
			options: isFlatStringArray(entry?.values) ? entry.values : undefined,
			default: entry?.default,
		});
	}
	for (const key of new Set([...configuredKeys, ...Object.keys(values)])) {
		if (!seen.has(key))
			fields.push({ key, kind: resolveKind(undefined, values[key]), secret: isMaskedSettingKey(key) });
	}
	return fields;
}

export function draftForField(field: SettingField, value: unknown): string {
	if (value === undefined || value === null) return "";
	if (field.kind === "string" || field.kind === "number" || field.kind === "enum") return String(value);
	return JSON.stringify(value, null, 2) ?? "";
}

export function isFieldDirty(field: SettingField, draft: unknown, value: unknown): boolean {
	if (field.kind === "boolean") return draft !== (value === true);
	if (field.kind === "stringArray" || field.kind === "record")
		return JSON.stringify(draft) !== JSON.stringify(value ?? undefined);
	return String(draft) !== draftForField(field, value);
}

export type AssembleError = "number" | "json" | "jsonArray" | "jsonObject";
export type AssembleResult = { ok: true; value: unknown } | { ok: false; error: AssembleError; detail?: string };

export function assembleFieldValue(field: SettingField, input: unknown): AssembleResult {
	switch (field.kind) {
		case "boolean":
			return { ok: true, value: input === true };
		case "enum":
		case "string":
			return { ok: true, value: typeof input === "string" ? input : String(input ?? "") };
		case "number": {
			const text = String(input ?? "").trim();
			const num = Number(text);
			return text !== "" && Number.isFinite(num) ? { ok: true, value: num } : { ok: false, error: "number" };
		}
		case "stringArray": {
			const value = typeof input === "string" ? safeJsonParse(input) : input;
			return isFlatStringArray(value) ? { ok: true, value } : { ok: false, error: "jsonArray" };
		}
		case "record": {
			const value = typeof input === "string" ? safeJsonParse(input) : input;
			return isFlatRecord(value) ? { ok: true, value } : { ok: false, error: "jsonObject" };
		}
		case "json": {
			if (typeof input !== "string") return { ok: true, value: input };
			try {
				return { ok: true, value: JSON.parse(input) };
			} catch (cause) {
				return { ok: false, error: "json", detail: cause instanceof Error ? cause.message : String(cause) };
			}
		}
	}
}
