/**
 * A2UI's pure rules (docs/design/a2ui.md §1, §4): what the `a2ui` tool accepts. The schema check is stock's JSON-Schema
 * validator over the merged v1.0 schema (`a2ui-schema.json`, scripts/gen-a2ui-schema.ts), injected so this file stays
 * free of omp. On top of it, what the schema cannot say or stock does not enforce:
 * - stock treats `unevaluatedProperties` as permissive, so unknown component properties and unknown function-call keys
 *   and arguments are refused here (the renderer's web_core would refuse them, and the person would see a broken card);
 * - stock before 19.8.9 compiles `\p{…}` patterns without the `u` flag, so metadata extension keys and component ids (UAX #31) are
 *   checked here;
 * - the state rules: one `root`, every child reference resolves, no cycles, surface ids unique in the session, a surface
 *   changes only in the turn that created it, and the size caps;
 * - `Model3D.url` names a model file by its suffix (`a2ui-model3d-contracts.ts`): the viewer reads no other file.
 * - File and Media allow only literal local paths, ImageCompare no web address. Diagram and patch text must have some content.
 * No agent-invoked renderer functions: `callRendererFunction` and `agentFunctionResponse` are refused.
 */
import catalog from "./a2ui-catalog.json";
import {
	A2UI_CATALOG_ID,
	A2UI_USE_HINT,
	type A2uiAction,
	type A2uiError,
	type A2uiToolDetails,
} from "./a2ui-contracts";
import { A2UI_LIMITS, A2UI_SIZE_MESSAGE, exceedsByteLimit } from "./a2ui-limits";
import { MODEL3D_URL_MESSAGE, model3dFormat } from "./a2ui-model3d-contracts";
import { a2uiLocalPath, IMAGE_COMPARE_MESSAGE, isComparableImage } from "./a2ui-rich-contracts";
import wireSchema from "./a2ui-schema.json";

export { A2UI_LIMITS, A2UI_USE_HINT };

type Rec = Record<string, unknown>;

export interface SchemaIssue {
	path: PropertyKey[];
	message: string;
	fromUnionBranch?: boolean;
}
/** Stock's `validateJsonSchemaValue(schema, value, root)`. */
export type SchemaValidate = (
	schema: unknown,
	value: unknown,
	root: unknown,
) => { success: boolean; issues: SchemaIssue[] };

/** An earlier `a2ui` call on the session's branch. */
export interface PriorCall {
	messages: unknown;
	/** It returned without error: what it sent was drawn. */
	ok: boolean;
	/** It belongs to the current turn (after the latest user message). */
	sameTurn: boolean;
	/** It sits before this call in the same assistant message: stock runs the two side by side, unordered. */
	sibling?: boolean;
}

export interface CheckResult {
	errors: A2uiError[];
	/** Surfaces this call created or changed and that still exist after it. */
	touched: string[];
	/** A touched surface holds a component whose action sends an event to the agent: the call waits for the person. */
	interactive: boolean;
}

interface Surface {
	components: Map<string, Rec>;
	dataModel: unknown;
}

const KINDS = ["createSurface", "updateComponents", "updateDataModel", "deleteSurface"] as const;
type Kind = (typeof KINDS)[number];
const REFUSED_KINDS: Record<string, string> = {
	callRendererFunction: "Momo runs no renderer function for the agent; send only surface messages.",
	agentFunctionResponse: "Momo's surfaces call no agent function; there is nothing to answer.",
};
const V08_KINDS = ["surfaceUpdate", "beginRendering", "dataModelUpdate"];
// Run web_core's ComponentId pattern here for definitions and references. Older stock would
// recheck it without the Unicode flag. Keep the full generated schema intact for the Rust tool.
const { pattern: idPattern, ...componentId } = wireSchema.$defs.ComponentId;
const UAX31 = new RegExp(idPattern, "u");
const schema = { ...wireSchema, $defs: { ...wireSchema.$defs, ComponentId: componentId } };
/** Pointer steps that would reach Object.prototype in omp's process (prototype pollution). */
const UNSAFE_KEYS = new Set(["__proto__", "constructor", "prototype"]);

const DEFS: Record<string, Rec> = schema.$defs;
const COMPONENTS: Record<string, Rec> = catalog.components;
const FUNCTIONS: Record<string, Rec> = catalog.functions;
export const A2UI_COMPONENT_NAMES = Object.keys(COMPONENTS);

function isRec(value: unknown): value is Rec {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function resolve(node: unknown): Rec {
	if (!isRec(node)) return {};
	const ref = node.$ref;
	if (typeof ref === "string" && ref.startsWith("#/$defs/")) return resolve(DEFS[ref.slice("#/$defs/".length)]);
	return node;
}

/** Every property name a schema node declares, through `$ref` and `allOf`. */
function declaredKeys(node: unknown, into = new Set<string>()): Set<string> {
	const target = resolve(node);
	if (isRec(target.properties)) for (const key of Object.keys(target.properties)) into.add(key);
	if (Array.isArray(target.allOf)) for (const part of target.allOf) declaredKeys(part, into);
	return into;
}

type RefPath = { path: string[]; list: boolean };

/** Where a component schema holds child ids: `ComponentId`/`Child` (one) and `ChildList` (an array or a template). */
function refPaths(node: unknown, path: string[] = [], out: RefPath[] = []): RefPath[] {
	if (!isRec(node)) return out;
	const ref = node.$ref;
	if (ref === "#/$defs/ComponentId" || ref === "#/$defs/Child") out.push({ path, list: false });
	else if (ref === "#/$defs/ChildList") out.push({ path, list: true });
	if (isRec(node.properties)) {
		for (const [key, child] of Object.entries(node.properties)) refPaths(child, [...path, key], out);
	}
	if (Array.isArray(node.allOf)) for (const part of node.allOf) refPaths(part, path, out);
	if (isRec(node.items)) refPaths(node.items, [...path, "*"], out);
	return out;
}

const COMMON_KEYS = declaredKeys(DEFS.ComponentCommon);
const COMPONENT_KEYS = new Map(
	A2UI_COMPONENT_NAMES.map(name => [name, declaredKeys(DEFS[`catalog_component_${name}`], new Set(COMMON_KEYS))]),
);
const COMPONENT_REFS = new Map(
	A2UI_COMPONENT_NAMES.map(name => [
		name,
		refPaths(DEFS[`catalog_component_${name}`]).filter(ref => ref.path[0] !== "id"),
	]),
);
const FUNCTION_ARGS = new Map<string, Set<string>>([
	...Object.entries(FUNCTIONS).map(([name, def]): [string, Set<string>] => [
		name,
		declaredKeys(isRec(def.properties) ? def.properties.args : undefined),
	]),
	[
		"@index",
		declaredKeys(isRec(DEFS.IndexSystemFunction.properties) ? DEFS.IndexSystemFunction.properties.args : undefined),
	],
]);

function pointer(path: readonly PropertyKey[]): string {
	return path.map(part => `/${String(part).replace(/~/g, "~0").replace(/\//g, "~1")}`).join("");
}

/** The ids a component names as children, with where. */
function childRefs(component: Rec): Array<{ id: unknown; path: string[] }> {
	const refs: Array<{ id: unknown; path: string[] }> = [];
	const walk = (value: unknown, rest: string[], at: string[], list: boolean) => {
		if (rest.length === 0) {
			if (!list) refs.push({ id: value, path: at });
			else if (Array.isArray(value)) {
				for (const [index, id] of value.entries()) refs.push({ id, path: [...at, String(index)] });
			} else if (isRec(value)) refs.push({ id: value.componentId, path: [...at, "componentId"] });
			return;
		}
		const [head, ...tail] = rest;
		if (head === "*") {
			if (Array.isArray(value)) {
				for (const [index, item] of value.entries()) walk(item, tail, [...at, String(index)], list);
			}
		} else if (isRec(value) && value[head] !== undefined) walk(value[head], tail, [...at, head], list);
	};
	for (const ref of COMPONENT_REFS.get(String(component.component)) ?? []) walk(component, ref.path, [], ref.list);
	return refs;
}

/** Function calls anywhere in a component: their keys and arguments are the catalog's, and their catalog is ours. */
function checkCalls(value: unknown, path: string[], report: (path: string[], message: string) => void): void {
	if (Array.isArray(value)) {
		for (const [index, item] of value.entries()) checkCalls(item, [...path, String(index)], report);
		return;
	}
	if (!isRec(value)) return;
	const name = value["@call"];
	const args = typeof name === "string" ? FUNCTION_ARGS.get(name) : undefined;
	if ("@call" in value && typeof name !== "string")
		report([...path, "@call"], "@call must be a function name string.");
	else if (typeof name === "string" && !args) {
		report(
			[...path, "@call"],
			`Unknown function "${name}". Momo runs: ${[...FUNCTION_ARGS.keys()].filter(key => key !== "@index").join(", ")}, @index.`,
		);
	}
	if (args) {
		for (const key of Object.keys(value)) {
			if (key === "@call" || key === "args") continue;
			if (key === "catalogId" && name !== "@index") {
				if (value.catalogId !== A2UI_CATALOG_ID)
					report([...path, key], `Only ${A2UI_CATALOG_ID} is available here.`);
				continue;
			}
			report([...path, key], `Function call "${name}" takes no "${key}" property.`);
		}
		if (isRec(value.args)) {
			for (const key of Object.keys(value.args)) {
				if (!args.has(key)) report([...path, "args", key], `"${name}" takes no argument "${key}".`);
			}
			// The schema's `format: uri`, which stock does not check; Momo opens only web pages.
			const url = value.args.url;
			if (name === "openUrl" && typeof url === "string" && !/^https?:\/\/[^\s/]+/i.test(url)) {
				report([...path, "args", "url"], "openUrl opens only an http(s) address.");
			}
		}
	}
	for (const [key, item] of Object.entries(value)) checkCalls(item, [...path, key], report);
}

/** Metadata extensions: apply the same UAX #31 rule on every supported version of stock. */
function checkMetadata(value: unknown, path: string[], report: (path: string[], message: string) => void): void {
	if (!isRec(value)) {
		report(path, "Metadata must be an object.");
		return;
	}
	for (const [key, extensions] of Object.entries(value)) {
		if (key !== "extensions") {
			report([...path, key], `Metadata holds only "extensions", not "${key}".`);
			continue;
		}
		if (!isRec(extensions)) {
			report([...path, key], "Extensions must be an object.");
			continue;
		}
		for (const name of Object.keys(extensions)) {
			if (!UAX31.test(name)) report([...path, key, name], `Extension name "${name}" is not a Unicode identifier.`);
		}
	}
}

/** A JSON Pointer's unescaped tokens (`/` and `""` are the root). */
function pointerTokens(path: string | undefined): string[] {
	return (path ?? "/")
		.split("/")
		.slice(1)
		.filter(token => token !== "")
		.map(token => token.replace(/~1/g, "/").replace(/~0/g, "~"));
}

/** Sets `value` at a JSON Pointer with the spec's upsert rules (`null` removes). An unsafe token changes nothing. */
function setAt(root: unknown, path: string | undefined, value: unknown): unknown {
	const tokens = pointerTokens(path);
	if (tokens.some(token => UNSAFE_KEYS.has(token))) return root;
	if (tokens.length === 0) return value === null ? {} : structuredClone(value);
	const top: Rec = isRec(root) ? root : {};
	let node: Rec | unknown[] = top;
	for (const [index, token] of tokens.entries()) {
		const last = index === tokens.length - 1;
		if (Array.isArray(node)) {
			const at = Number(token);
			if (last) {
				if (value === null) node.splice(at, 1);
				else node[at] = structuredClone(value);
				break;
			}
			const next: unknown = node[at];
			node = node[at] = isRec(next) || Array.isArray(next) ? next : {};
		} else {
			if (last) {
				if (value === null) delete node[token];
				else node[token] = structuredClone(value);
				break;
			}
			const next: unknown = node[token];
			node = node[token] = isRec(next) || Array.isArray(next) ? next : {};
		}
	}
	return top;
}

/** A valid envelope's kind, body and surface. */
function bodyOf(envelope: unknown): { kind: Kind; body: Rec; id: string } | undefined {
	if (!isRec(envelope)) return undefined;
	const kind = KINDS.find(name => name in envelope);
	const body = kind ? envelope[kind] : undefined;
	return kind && isRec(body) ? { kind, body, id: String(body.surfaceId) } : undefined;
}

/** Applies a valid envelope to the session state. */
function apply(envelope: unknown, turn: Map<string, Surface>, alive: Set<string>): void {
	const parsed = bodyOf(envelope);
	if (!parsed) return;
	const { kind, body, id } = parsed;
	if (kind === "createSurface") {
		alive.add(id);
		const surface: Surface = { components: new Map(), dataModel: {} };
		turn.set(id, surface);
		if (body.dataModel !== undefined) surface.dataModel = structuredClone(body.dataModel);
		for (const component of Array.isArray(body.components) ? body.components : []) {
			if (isRec(component)) surface.components.set(String(component.id), component);
		}
		return;
	}
	if (kind === "deleteSurface") {
		alive.delete(id);
		turn.delete(id);
		return;
	}
	const surface = turn.get(id);
	if (!surface) return;
	if (kind === "updateComponents") {
		for (const component of Array.isArray(body.components) ? body.components : []) {
			if (isRec(component)) surface.components.set(String(component.id), component);
		}
	} else
		surface.dataModel = setAt(surface.dataModel, typeof body.path === "string" ? body.path : undefined, body.value);
}

/** One envelope's shape: its kind, the catalog, unknown keys, and the schema. */
function checkEnvelope(envelope: unknown, at: string[], validate: SchemaValidate, errors: A2uiError[]): void {
	const report = (path: string[], message: string, surfaceId?: string) =>
		errors.push({
			code: "VALIDATION_FAILED",
			...(surfaceId ? { surfaceId } : {}),
			path: pointer([...at, ...path]),
			message,
		});
	if (!isRec(envelope)) {
		report([], "Each message must be an object.");
		return;
	}
	const refused = Object.keys(REFUSED_KINDS).find(key => key in envelope);
	if (refused) {
		report([refused], REFUSED_KINDS[refused]);
		return;
	}
	if (V08_KINDS.some(key => key in envelope)) {
		report(
			[],
			"This is A2UI v0.8. Send v1.0 messages: createSurface, updateComponents, updateDataModel, deleteSurface.",
		);
		return;
	}
	if (envelope.version !== "1.0") {
		report(["version"], 'Every message needs "version": "1.0".');
		return;
	}
	const kinds = KINDS.filter(kind => kind in envelope);
	if (kinds.length !== 1) {
		report([], `A message holds exactly one of ${KINDS.join(", ")}.`);
		return;
	}
	const kind = kinds[0];
	const body = envelope[kind];
	if (!isRec(body)) {
		report([kind], `${kind} must be an object.`);
		return;
	}
	const surfaceId = typeof body.surfaceId === "string" ? body.surfaceId : undefined;
	const local = (path: string[], message: string) => report([kind, ...path], message, surfaceId);
	if (
		kind === "updateDataModel" &&
		pointerTokens(typeof body.path === "string" ? body.path : undefined).some(token => UNSAFE_KEYS.has(token))
	) {
		local(["path"], "A data model path cannot step through __proto__, constructor or prototype.");
	}
	// Strip what stock cannot validate (UAX #31 patterns), after checking it here.
	const stripped: Rec = { ...body };
	if (kind === "createSurface") {
		if (body.catalogId !== undefined && body.catalogId !== A2UI_CATALOG_ID) {
			local(["catalogId"], `Only ${A2UI_CATALOG_ID} is available here (or leave catalogId out).`);
		}
		// `local` already starts the path at the kind.
		if ("metadata" in body) checkMetadata(body.metadata, ["metadata"], local);
		delete stripped.metadata;
	}
	const components = body.components;
	if (Array.isArray(components)) {
		stripped.components = components.map((component, index) => {
			const path = ["components", String(index)];
			if (!isRec(component)) return component;
			const type = component.component;
			if (typeof type !== "string" || !COMPONENT_KEYS.has(type)) {
				local(
					[...path, "component"],
					`Unknown component ${JSON.stringify(type)}. Momo draws: ${A2UI_COMPONENT_NAMES.join(", ")}.`,
				);
				return component;
			}
			for (const ref of [{ id: component.id, path: ["id"] }, ...childRefs(component)]) {
				if (typeof ref.id === "string" && UAX31.test(ref.id)) continue;
				local(
					[...path, ...ref.path],
					`Component id ${JSON.stringify(ref.id)} must be an identifier: letters, digits and _, not starting with a digit.`,
				);
			}
			const allowed = COMPONENT_KEYS.get(type) ?? new Set<string>();
			for (const key of Object.keys(component)) {
				if (!allowed.has(key)) local([...path, key], `${type} has no property "${key}".`);
			}
			if (component["@catalogId"] !== undefined && component["@catalogId"] !== A2UI_CATALOG_ID) {
				local([...path, "@catalogId"], `Only ${A2UI_CATALOG_ID} is available here.`);
			}
			if ("@metadata" in component) checkMetadata(component["@metadata"], [...path, "@metadata"], local);
			// A non-string url is the schema's to refuse (a literal, like Image.url: no binding can build it).
			if (type === "Model3D" && typeof component.url === "string" && !model3dFormat(component.url)) {
				local([...path, "url"], MODEL3D_URL_MESSAGE);
			}
			if (type === "File" || type === "Media") {
				const key = type === "File" ? "path" : "url";
				const value = component[key];
				if (typeof value === "string" && !a2uiLocalPath(value))
					local([...path, key], "Use a local file path without parent directory segments.");
			}
			for (const key of type === "ImageCompare" ? ["before", "after"] : []) {
				const value = component[key];
				if (typeof value === "string" && !isComparableImage(value)) local([...path, key], IMAGE_COMPARE_MESSAGE);
			}
			for (const key of type === "Diagram" ? ["source"] : type === "Diff" ? ["patch", "diff"] : []) {
				const value = component[key];
				if (typeof value === "string" && !value.trim()) local([...path, key], "Expected non-blank text.");
			}
			checkCalls(component, path, local);
			const { "@metadata": _metadata, ...rest } = component;
			// One component against its own schema: pointed errors instead of a failed oneOf over the catalog.
			const own = validate(
				{ allOf: [{ $ref: "#/$defs/ComponentCommon" }, { $ref: `#/$defs/catalog_component_${type}` }] },
				rest,
				schema,
			);
			for (const issue of pickIssues(own.issues)) local([...path, ...issue.path.map(String)], issue.message);
			return rest;
		});
	}
	if (errors.length > 0) return;
	const whole = validate(schema, { ...envelope, [kind]: stripped }, schema);
	if (!whole.success)
		for (const issue of pickIssues(whole.issues)) report(issue.path.map(String), issue.message, surfaceId);
}

/** The issues worth showing: outside failed union branches first, else the deepest (most specific) guesses. */
function pickIssues(issues: readonly SchemaIssue[]): SchemaIssue[] {
	const direct = issues.filter(issue => !issue.fromUnionBranch);
	if (direct.length > 0) return direct.slice(0, 3);
	const deepest = Math.max(0, ...issues.map(issue => issue.path.length));
	return issues.filter(issue => issue.path.length === deepest).slice(0, 3);
}

/** A surface the call left: one root, references that resolve, no cycles, bounded size and depth. */
function checkSurface(id: string, surface: Surface, errors: A2uiError[]): void {
	const fail = (path: string, message: string, code: A2uiError["code"] = "VALIDATION_FAILED") =>
		errors.push({ code, surfaceId: id, path, message });
	if (surface.components.size > A2UI_LIMITS.components) {
		fail("", `Surface ${id} has ${surface.components.size} components; at most ${A2UI_LIMITS.components}.`);
	}
	if (exceedsByteLimit(surface.dataModel, A2UI_LIMITS.dataModelBytes)) {
		fail("", `Surface ${id}'s data model is over ${A2UI_LIMITS.dataModelBytes / 1024} KB.`);
	}
	if (!surface.components.has("root")) {
		fail("", `Surface ${id} has no component with id "root"; it is what the surface shows.`, "INTEGRITY_ERROR");
		return;
	}
	for (const [componentId, component] of surface.components) {
		for (const ref of childRefs(component)) {
			if (typeof ref.id !== "string" || !surface.components.has(ref.id)) {
				fail(
					`/${componentId}/${ref.path.join("/")}`,
					`${componentId} names child ${JSON.stringify(ref.id)}, which this surface does not have.`,
					"INTEGRITY_ERROR",
				);
			}
		}
	}
	const visit = (componentId: string, trail: string[]): boolean => {
		if (trail.includes(componentId)) {
			fail(
				`/${componentId}`,
				`Components ${[...trail, componentId].join(" → ")} contain each other.`,
				"INTEGRITY_ERROR",
			);
			return false;
		}
		if (trail.length >= A2UI_LIMITS.depth) {
			fail(`/${componentId}`, `Surface ${id} nests deeper than ${A2UI_LIMITS.depth} levels.`);
			return false;
		}
		const component = surface.components.get(componentId);
		if (!component) return true;
		for (const ref of childRefs(component)) {
			if (typeof ref.id === "string" && !visit(ref.id, [...trail, componentId])) return false;
		}
		return true;
	};
	visit("root", []);
}

function hasEventAction(surface: Surface): boolean {
	return [...surface.components.values()].some(component => isRec(component.action) && isRec(component.action.event));
}

/** The messages' shape alone (no session state): each envelope against the schema, the catalog and the caps. */
export function checkA2uiMessages(messages: unknown, validate: SchemaValidate): A2uiError[] {
	const errors: A2uiError[] = [];
	if (!Array.isArray(messages) || messages.length === 0) {
		errors.push({
			code: "VALIDATION_FAILED",
			path: "/messages",
			message: "messages must be a non-empty array of A2UI v1.0 messages.",
		});
	} else if (exceedsByteLimit(messages, A2UI_LIMITS.messagesBytes)) {
		errors.push({
			code: "VALIDATION_FAILED",
			path: "/messages",
			message: A2UI_SIZE_MESSAGE,
		});
	} else {
		for (const [index, envelope] of messages.entries()) {
			checkEnvelope(envelope, ["messages", String(index)], validate, errors);
		}
	}
	return errors.slice(0, A2UI_LIMITS.errors);
}

/**
 * Checks one call's `messages` against the catalog and the session's earlier calls; nothing is drawn unless `errors` is
 * empty.
 */
export function checkA2uiCall(messages: unknown, prior: readonly PriorCall[], validate: SchemaValidate): CheckResult {
	const shape = checkA2uiMessages(messages, validate);
	if (shape.length > 0 || !Array.isArray(messages)) return { errors: shape, touched: [], interactive: false };
	if (prior.some(call => call.sibling)) {
		const message =
			"Send one a2ui call per message: stock runs calls of one message side by side, so this one's surfaces would race the earlier call's. Put every surface message in that one call.";
		return { errors: [{ code: "INTEGRITY_ERROR", path: "/messages", message }], touched: [], interactive: false };
	}
	const errors: A2uiError[] = [];
	const done = (): CheckResult => ({ errors: errors.slice(0, A2UI_LIMITS.errors), touched: [], interactive: false });

	// The session so far: surface ids alive in it, and this turn's surfaces in full.
	const alive = new Set<string>();
	const turn = new Map<string, Surface>();
	for (const call of prior) {
		if (!call.ok || !Array.isArray(call.messages)) continue;
		for (const envelope of call.messages) {
			const parsed = bodyOf(envelope);
			if (!parsed) continue;
			if (call.sameTurn) apply(envelope, turn, alive);
			else if (parsed.kind === "createSurface") alive.add(parsed.id);
			else if (parsed.kind === "deleteSurface") alive.delete(parsed.id);
		}
	}
	const touched = new Set<string>();
	for (const [index, envelope] of messages.entries()) {
		const parsed = bodyOf(envelope);
		if (!parsed) continue;
		const { kind, id } = parsed;
		const path = `/messages/${index}/${kind}/surfaceId`;
		if (kind === "createSurface" && alive.has(id)) {
			errors.push({
				code: "INTEGRITY_ERROR",
				surfaceId: id,
				path,
				message: `Surface ${id} already exists in this session; use a new surfaceId.`,
			});
			continue;
		}
		if (kind !== "createSurface" && !turn.has(id)) {
			errors.push({
				code: "INTEGRITY_ERROR",
				surfaceId: id,
				path,
				message: alive.has(id)
					? `Surface ${id} belongs to an earlier turn and can no longer change; create a new surface.`
					: `There is no surface ${id} in this turn; create it first.`,
			});
			continue;
		}
		apply(envelope, turn, alive);
		if (kind === "deleteSurface") touched.delete(id);
		else touched.add(id);
	}
	if (errors.length > 0) return done();
	const left = [...touched].flatMap(id => {
		const surface = turn.get(id);
		return surface ? [{ id, surface }] : [];
	});
	for (const { id, surface } of left) checkSurface(id, surface, errors);
	if (errors.length > 0) return done();
	return { errors: [], touched: [...touched], interactive: left.some(({ surface }) => hasEventAction(surface)) };
}

/** The agent-facing text of refused messages. */
export function a2uiErrorText(errors: readonly A2uiError[]): string {
	return [
		"Not shown: the messages are not valid A2UI for Momo. Fix these and call a2ui again.",
		...errors.map(error => JSON.stringify(error)),
	].join("\n");
}

/**
 * Why nobody can press an event button in this session, or undefined when someone can. A session without `ask` or
 * without a window would leave the call waiting forever.
 */
export function a2uiUnanswerable(activeTools: readonly string[], canAsk: boolean): A2uiError | undefined {
	const why = !activeTools.includes("ask")
		? "Nobody is there to press a button: this is an unattended run."
		: !canAsk
			? "Nobody can press a button here: this session has no Momo window."
			: undefined;
	if (!why) return undefined;
	return {
		code: "VALIDATION_FAILED",
		path: "/messages",
		message: `${why} Show the surface without an event button, or decide yourself.`,
	};
}

/**
 * A schema's props as an agent reads them: `*` when required, enum values after `:`, an array entry's own fields in
 * `[…]`. `told` keeps the values first given for each prop name, so a list already spelled out (`tone`, `align`) is not
 * paid for again; one that differs is written out.
 */
function propsText(node: Rec, required: ReadonlySet<string>, told: Map<string, string>): string[] {
	return Object.entries(isRec(node.properties) ? node.properties : {})
		.filter(([key]) => key !== "component" && key !== "weight")
		.map(([key, prop]) => {
			let detail = "";
			if (isRec(prop) && Array.isArray(prop.enum)) {
				const set = prop.enum.map(String).sort().join("|");
				if (told.get(key) !== set) detail = `:${prop.enum.join("|")}`;
				if (!told.has(key)) told.set(key, set);
			}
			if (isRec(prop) && isRec(prop.items) && isRec(prop.items.properties)) {
				const own = new Set(Array.isArray(prop.items.required) ? prop.items.required.map(String) : []);
				detail = `[${propsText(prop.items, own, told).join(",")}]`;
			}
			return `${key}${required.has(key) ? "*" : ""}${detail}`;
		});
}

function componentLine(name: string, told: Map<string, string>): string {
	const def = resolve(DEFS[`catalog_component_${name}`]);
	const parts = [def, ...(Array.isArray(def.allOf) ? def.allOf.map(resolve) : [])];
	const required = new Set(parts.flatMap(part => (Array.isArray(part.required) ? part.required.map(String) : [])));
	const props = parts.flatMap(part => propsText(part, required, told));
	return `${name}(${props.join(",")})`;
}

const EXAMPLE = [
	{
		version: "1.0",
		createSurface: {
			surfaceId: "city",
			components: [
				{ id: "root", component: "Column", children: ["c", "go"] },
				{ id: "c", component: "TextField", label: "City", value: { "@path": "/city" } },
				{
					id: "go",
					component: "Button",
					child: "t",
					action: { event: { name: "search", context: { city: { "@path": "/city" } } } },
				},
				{ id: "t", component: "Text", text: "Search" },
			],
			dataModel: { city: "" },
		},
	},
];

export function a2uiToolDescription(): string {
	const told = new Map<string, string>();
	return [
		"Prefer a2ui for structured visuals. Use gui_visualize for custom interactive HTML, ask for quick questions.",
		A2UI_USE_HINT,
		'Each message: "version":"1.0" plus createSurface, updateComponents, updateDataModel or deleteSurface. Flat components, one root, child ids (letters, digits, _). Bind inputs via {"@path":"/key"}.',
		"Returns immediately unless an event button waits for a press. Returns action with resolved context, plus model if createSurface.sendDataModel=true.",
		"Unique surfaceId per session. Update only in the creating turn. Never request passwords or other secrets. Answers stay in session.",
		`Components (* required, [entry fields], options listed once, File/Media/ImageCompare local only, Diff: before+after, patch or diff): ${A2UI_COMPONENT_NAMES.map(name => componentLine(name, told)).join(";")}.`,
		`Functions in values or @checks [{condition,message}] via {"@call":name,"args":{...}}: ${Object.keys(FUNCTIONS).join(",")},@index.`,
		`Example: ${JSON.stringify(EXAMPLE)}`,
	].join("\n");
}

/** Earlier `a2ui` calls on the branch, oldest first, with whether each succeeded and belongs to this turn. */
export function a2uiPriorCalls(entries: readonly unknown[], tool: string, current: string): PriorCall[] {
	const messages = entries.flatMap(entry =>
		isRec(entry) && entry.type === "message" && isRec(entry.message) ? [entry.message] : [],
	);
	const turnStart = messages.findLastIndex(message => message.role === "user");
	const failed = new Map<string, boolean>();
	for (const message of messages) {
		if (message.role === "toolResult" && typeof message.toolCallId === "string")
			failed.set(message.toolCallId, message.isError === true);
	}
	const calls: PriorCall[] = [];
	for (const [index, message] of messages.entries()) {
		if (message.role !== "assistant" || !Array.isArray(message.content)) continue;
		const blocks = message.content.filter(block => isRec(block) && block.type === "toolCall" && block.name === tool);
		const own = blocks.findIndex(block => isRec(block) && block.id === current);
		for (const [position, block] of blocks.entries()) {
			if (!isRec(block) || position === own || (own >= 0 && position > own)) continue;
			const id = String(block.id);
			calls.push({
				messages: isRec(block.arguments) ? block.arguments.messages : undefined,
				ok: failed.get(id) === false,
				sameTurn: index > turnStart,
				...(own >= 0 ? { sibling: true } : {}),
			});
		}
	}
	return calls;
}

/** The person's answer (the marker form's one field) as the tool's text and details. */
export function a2uiAnswer(raw: unknown): { text: string; details: A2uiToolDetails } {
	const text = typeof raw === "string" ? raw : "";
	let parsed: unknown;
	try {
		parsed = JSON.parse(text);
	} catch {
		parsed = undefined;
	}
	if (
		isRec(parsed) &&
		typeof parsed.name === "string" &&
		typeof parsed.surfaceId === "string" &&
		typeof parsed.sourceComponentId === "string" &&
		isRec(parsed.context)
	) {
		const action: A2uiAction = {
			name: parsed.name,
			surfaceId: parsed.surfaceId,
			sourceComponentId: parsed.sourceComponentId,
			...(typeof parsed.timestamp === "string" ? { timestamp: parsed.timestamp } : {}),
			...(typeof parsed.userMessage === "string" ? { userMessage: parsed.userMessage } : {}),
			context: parsed.context,
			...(isRec(parsed.dataModel) ? { dataModel: parsed.dataModel } : {}),
		};
		return {
			text: [
				`The person pressed ${action.sourceComponentId} (action "${action.name}") on surface ${action.surfaceId}.`,
				...(action.userMessage ? [action.userMessage] : []),
				JSON.stringify(action),
			].join("\n"),
			details: { action },
		};
	}
	return {
		text: `The person answered in text (their Momo showed the surface as a plain question):\n${text}`,
		details: { text },
	};
}
