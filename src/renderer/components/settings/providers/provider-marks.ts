/**
 * Brand marks for provider rows: which vendored symbol (src/renderer/assets/provider-marks,
 * monochrome `currentColor` SVGs from @lobehub/icons, MIT; see THIRD_PARTY_NOTICES.txt) belongs to which stock
 * provider id, and which company a provider sorts under. Pure: no React, no IPC.
 *
 * The ids are the ones stock omp reports (its `/login` provider list plus the model catalog's
 * provider ids). A provider with no mark is one of `FALLBACK_PROVIDER_IDS` (no permissively
 * licensed symbol exists for it) or an id this build has never heard of (a custom endpoint, a
 * newer omp); both draw the neutral first-letter glyph. `provider-marks.test.tsx` pins every
 * stock id to a mark or to the fallback list, so a provider added by a stock update fails there
 * instead of silently drawing a letter.
 */

import { isClaudeKeyProvider } from "../../../../../resources/gui-bridge/claude-key-id";
import { accountListProvider, accountProviderKey, modelListKey } from "../../../../shared/account-provider";
import type { BackendId } from "../../../../shared/agent-backends";
import alibabacloud from "../../../assets/provider-marks/alibabacloud.svg?raw";
import anthropic from "../../../assets/provider-marks/anthropic.svg?raw";
import antigravity from "../../../assets/provider-marks/antigravity.svg?raw";
import apple from "../../../assets/provider-marks/apple.svg?raw";
import azure from "../../../assets/provider-marks/azure.svg?raw";
import baiducloud from "../../../assets/provider-marks/baiducloud.svg?raw";
import baseten from "../../../assets/provider-marks/baseten.svg?raw";
import bedrock from "../../../assets/provider-marks/bedrock.svg?raw";
import cerebras from "../../../assets/provider-marks/cerebras.svg?raw";
import chutes from "../../../assets/provider-marks/chutes.svg?raw";
import cline from "../../../assets/provider-marks/cline.svg?raw";
import cloudflare from "../../../assets/provider-marks/cloudflare.svg?raw";
import commandcode from "../../../assets/provider-marks/commandcode.svg?raw";
import cursor from "../../../assets/provider-marks/cursor.svg?raw";
import deepinfra from "../../../assets/provider-marks/deepinfra.svg?raw";
import deepseek from "../../../assets/provider-marks/deepseek.svg?raw";
import devin from "../../../assets/provider-marks/devin.svg?raw";
import exa from "../../../assets/provider-marks/exa.svg?raw";
import fireworks from "../../../assets/provider-marks/fireworks.svg?raw";
import gemini from "../../../assets/provider-marks/gemini.svg?raw";
import githubcopilot from "../../../assets/provider-marks/githubcopilot.svg?raw";
import gmicloud from "../../../assets/provider-marks/gmicloud.svg?raw";
import groq from "../../../assets/provider-marks/groq.svg?raw";
import huggingface from "../../../assets/provider-marks/huggingface.svg?raw";
import inception from "../../../assets/provider-marks/inception.svg?raw";
import kagi from "../../../assets/provider-marks/kagi.svg?raw";
import kilocode from "../../../assets/provider-marks/kilocode.svg?raw";
import kimi from "../../../assets/provider-marks/kimi.svg?raw";
import kiro from "../../../assets/provider-marks/kiro.svg?raw";
import liquid from "../../../assets/provider-marks/liquid.svg?raw";
import lmstudio from "../../../assets/provider-marks/lmstudio.svg?raw";
import meta from "../../../assets/provider-marks/meta.svg?raw";
import minimax from "../../../assets/provider-marks/minimax.svg?raw";
import mistral from "../../../assets/provider-marks/mistral.svg?raw";
import moonshot from "../../../assets/provider-marks/moonshot.svg?raw";
import novita from "../../../assets/provider-marks/novita.svg?raw";
import nvidia from "../../../assets/provider-marks/nvidia.svg?raw";
import ollama from "../../../assets/provider-marks/ollama.svg?raw";
import openai from "../../../assets/provider-marks/openai.svg?raw";
import opencode from "../../../assets/provider-marks/opencode.svg?raw";
import openrouter from "../../../assets/provider-marks/openrouter.svg?raw";
import perplexity from "../../../assets/provider-marks/perplexity.svg?raw";
import qwen from "../../../assets/provider-marks/qwen.svg?raw";
import sakana from "../../../assets/provider-marks/sakana.svg?raw";
import sambanova from "../../../assets/provider-marks/sambanova.svg?raw";
import siliconcloud from "../../../assets/provider-marks/siliconcloud.svg?raw";
import snowflake from "../../../assets/provider-marks/snowflake.svg?raw";
import stepfun from "../../../assets/provider-marks/stepfun.svg?raw";
import tavily from "../../../assets/provider-marks/tavily.svg?raw";
import together from "../../../assets/provider-marks/together.svg?raw";
import venice from "../../../assets/provider-marks/venice.svg?raw";
import vercel from "../../../assets/provider-marks/vercel.svg?raw";
import vertexai from "../../../assets/provider-marks/vertexai.svg?raw";
import vllm from "../../../assets/provider-marks/vllm.svg?raw";
import xai from "../../../assets/provider-marks/xai.svg?raw";
import xiaomimimo from "../../../assets/provider-marks/xiaomimimo.svg?raw";
import zai from "../../../assets/provider-marks/zai.svg?raw";
import zhipu from "../../../assets/provider-marks/zhipu.svg?raw";
import { modelDisplayName } from "./provider-catalog";

/** Every vendored symbol, by its file name in src/renderer/assets/provider-marks. */
export const MARK_SOURCES = {
	alibabacloud,
	anthropic,
	antigravity,
	apple,
	azure,
	baiducloud,
	baseten,
	bedrock,
	cerebras,
	chutes,
	cline,
	cloudflare,
	commandcode,
	cursor,
	deepinfra,
	deepseek,
	devin,
	exa,
	fireworks,
	gemini,
	githubcopilot,
	gmicloud,
	groq,
	huggingface,
	inception,
	kagi,
	kilocode,
	kimi,
	kiro,
	liquid,
	lmstudio,
	meta,
	minimax,
	mistral,
	moonshot,
	novita,
	nvidia,
	ollama,
	openai,
	opencode,
	openrouter,
	perplexity,
	qwen,
	sakana,
	sambanova,
	siliconcloud,
	snowflake,
	stepfun,
	tavily,
	together,
	venice,
	vercel,
	vertexai,
	vllm,
	xai,
	xiaomimimo,
	zai,
	zhipu,
} as const;

export type MarkId = keyof typeof MARK_SOURCES;

interface Brand {
	mark: MarkId;
	/** The company the row sorts under; a company's providers sit next to each other. */
	company: string;
}

const BRAND_GROUPS: readonly (readonly [MarkId, string, readonly string[]])[] = [
	["alibabacloud", "Alibaba", ["alibaba-coding-plan", "alibaba-token-plan"]],
	["qwen", "Alibaba", ["qwen-portal"]],
	["bedrock", "Amazon", ["amazon-bedrock", "bedrock-mantle"]],
	["kiro", "Amazon", ["kiro"]],
	["anthropic", "Anthropic", ["anthropic", "anthropic-long-lived"]],
	["apple", "Apple", ["apple"]],
	["baiducloud", "Baidu", ["qianfan"]],
	["baseten", "Baseten", ["baseten"]],
	["cerebras", "Cerebras", ["cerebras"]],
	["chutes", "Chutes", ["chutes"]],
	["cline", "Cline", ["cline-pass"]],
	["cloudflare", "Cloudflare", ["cloudflare-ai-gateway", "cloudflare-workers-ai"]],
	["commandcode", "Command Code", ["commandcode"]],
	["cursor", "Cursor", ["cursor"]],
	["deepinfra", "DeepInfra", ["deepinfra"]],
	["deepseek", "DeepSeek", ["deepseek"]],
	["devin", "Devin", ["devin", "devin-cli", "devin-windsurf"]],
	["exa", "Exa", ["exa"]],
	["fireworks", "Fireworks AI", ["firepass", "fireworks", "fireworks-nexus"]],
	["githubcopilot", "GitHub", ["github-copilot"]],
	["gmicloud", "GMI Cloud", ["gmi-cloud"]],
	["antigravity", "Google", ["antigravity-cli", "google-antigravity"]],
	["gemini", "Google", ["google", "google-ai-ultra", "google-gemini-cli"]],
	["vertexai", "Google", ["google-vertex"]],
	["groq", "Groq", ["groq"]],
	["huggingface", "Hugging Face", ["huggingface"]],
	["inception", "Inception", ["inception"]],
	["kagi", "Kagi", ["kagi"]],
	["kilocode", "Kilo Code", ["kilo"]],
	["liquid", "Liquid AI", ["liquid"]],
	["lmstudio", "LM Studio", ["lm-studio"]],
	["meta", "Meta", ["meta"]],
	["azure", "Microsoft", ["azure"]],
	["minimax", "MiniMax", ["minimax", "minimax-cn", "minimax-code", "minimax-code-cn"]],
	["mistral", "Mistral AI", ["mistral"]],
	["kimi", "Moonshot AI", ["kimi-code", "kimi-code-global"]],
	["moonshot", "Moonshot AI", ["moonshot"]],
	["novita", "Novita AI", ["novita"]],
	["nvidia", "NVIDIA", ["nvidia"]],
	["ollama", "Ollama", ["ollama", "ollama-cloud"]],
	["openai", "OpenAI", ["openai", "openai-codex", "openai-codex-device"]],
	["opencode", "OpenCode", ["opencode-go", "opencode-zen"]],
	["openrouter", "OpenRouter", ["openrouter"]],
	["perplexity", "Perplexity", ["perplexity"]],
	["sakana", "Sakana AI", ["sakana"]],
	["sambanova", "SambaNova", ["sambanova"]],
	["siliconcloud", "SiliconFlow", ["siliconflow", "siliconflow-cn"]],
	["snowflake", "Snowflake", ["snowflake"]],
	["stepfun", "StepFun", ["stepfun"]],
	["tavily", "Tavily", ["tavily"]],
	["together", "Together AI", ["together"]],
	["venice", "Venice", ["venice"]],
	["vercel", "Vercel", ["vercel-ai-gateway"]],
	["vllm", "vLLM", ["vllm"]],
	["xai", "xAI", ["xai", "xai-oauth"]],
	["xiaomimimo", "Xiaomi", ["xiaomi", "xiaomi-token-plan-ams", "xiaomi-token-plan-cn", "xiaomi-token-plan-sgp"]],
	["zai", "Z.AI", ["zai", "zai-coding-plan"]],
	["zhipu", "Zhipu AI", ["zhipu-coding-plan"]],
];

/** Stock provider id → symbol and company. Providers of one company share the company string. */
export const PROVIDER_BRANDS: Readonly<Record<string, Brand>> = Object.fromEntries(
	BRAND_GROUPS.flatMap(([mark, company, ids]) => ids.map(id => [id, { mark, company }] as const)),
);

/**
 * Stock providers drawn with the neutral glyph on purpose: no symbol for them ships in a
 * permissively licensed icon set (or they are local and generic: `local`, `web`). Everything
 * else stock lists has an entry in PROVIDER_BRANDS.
 */
export const FALLBACK_PROVIDER_IDS: readonly string[] = [
	"abliteration",
	"aiand",
	"aimlapi",
	"arkanecloud",
	"bifrost",
	"charm-hyper",
	"coralbricks",
	"coralbricks-subscription",
	"coreweave",
	"factory-droid",
	"gitlab-duo",
	"gitlab-duo-agent",
	"helmcode",
	"litellm",
	"llama.cpp",
	"local",
	"modal",
	"modular",
	"muse-code",
	"nace",
	"nanogpt",
	"neuralwatt",
	"otari",
	"parallel",
	"refuseless",
	"sarvam",
	"scaleway",
	"singularityapi-dev",
	"singularityapi-tech",
	"stencil",
	"subq",
	"synthetic",
	"typesafe",
	"umans",
	"verda",
	"wafer-serverless",
	"web",
	"yolo-auto",
	"zenmux",
];

export interface ProviderBrand {
	/** Sort key: the company, or the provider's own name when it has no brand entry. */
	company: string;
	/** The vendored symbol, or null for the fallback glyph. */
	mark: MarkId | null;
}

export function providerBrand(provider: { id: string; name: string }): ProviderBrand {
	// Resolve registry spellings without collapsing Antigravity into the Google heading.
	const key = accountProviderKey({ kind: "omp" }, provider.id);
	const known = PROVIDER_BRANDS[isClaudeKeyProvider(key) ? "anthropic" : key];
	return known ? { company: known.company, mark: known.mark } : { company: provider.name, mark: null };
}

/** A heading for the registry and the model picker. Custom endpoints keep their own name. */
export function accountProviderName(id: string): string {
	if (id === "google-vertex") return "Vertex AI";
	if (id === "openai_compatible") return "OpenAI-Compatible";
	if (id === "generic_pty") return "PTY";
	if (id === "bedrock" || id === "amazon-bedrock") return "Bedrock";
	if (id === "omp") return "OMP";
	const brand = providerBrand({ id, name: id });
	return brand.mark === id || id === "google" ? brand.company : id;
}

/** The service on a row is determined by its connection, independent of the model's author. */
export function accountRouteLabel(backend: BackendId, provider?: string | null): string {
	const id = backend.kind === "omp" ? provider : backend.provider;
	switch (id) {
		case "google-ai-ultra":
			return "Gemini Ultra";
		case "google-gemini-cli":
			return "Gemini CLI";
		case "codex":
		case "openai-codex":
			return "Codex";
		case "openai-codex-device":
			return "Codex Device";
		case "xai-oauth":
			return "Grok";
	}
	const key = accountProviderKey(backend, provider);
	if (key === "antigravity-cli") return "Antigravity";
	if (key === "google") return "Gemini";
	if (key === "anthropic") return "Claude";
	if (isClaudeKeyProvider(key)) return "Claude API";
	return accountProviderName(key);
}

/**
 * The model family a symbol stands for, where it is not the company's own name: the mark says it already, so a chip
 * beside the mark can leave it out. Only names the vendors print on their own models (Anthropic's Claude, Google's
 * Gemini, xAI's Grok); OpenAI's GPT is a model line, not a brand the mark draws, so it stays.
 */
const MARK_FAMILY: Partial<Record<MarkId, string>> = { anthropic: "Claude", gemini: "Gemini", xai: "Grok" };

/**
 * A model's name for a chip that already shows its provider's mark: a leading word equal to the brand the mark draws
 * (the company's first word, or its model family) is dropped when what follows still starts with a word ("Claude Opus
 * 5.5" → "Opus 5.5"), never when only a number would be left ("Gemini 3 Pro", "Grok 5" stay whole). No mark, or no
 * such word: the name as stock gives it. Tooltips keep the full name.
 */
export function chipModelName(provider: { id: string; name: string }, name: string): string {
	const { company, mark } = providerBrand(provider);
	if (mark === null) return name;
	const brands = [company.split(" ")[0], MARK_FAMILY[mark]].filter((word): word is string => !!word);
	const match = /^(\S+?):?\s+(\p{L}.*)$/u.exec(name.trim());
	if (!match) return name;
	const [, lead = "", rest = ""] = match;
	return brands.some(word => word.localeCompare(lead, undefined, { sensitivity: "base" }) === 0) ? rest : name;
}

const CHAT_FAMILIES: Record<string, { provider: string; mark: MarkId }> = {
	gpt: { provider: "openai", mark: "openai" },
	claude: { provider: "anthropic", mark: "anthropic" },
	gemini: { provider: "google", mark: "gemini" },
};

/** Chat and live work can show a version alone. Keep the family when a different service's mark is drawn. */
export function chatModelLabel(provider: string, title: string) {
	const match = /^(gpt|claude|gemini)[-\s]+(.+)$/i.exec(title.trim());
	const family = match?.[1]?.toLowerCase();
	const vendor = family ? CHAT_FAMILIES[family] : undefined;
	// Some recorded turns and live workers supply just the model id.
	const id = provider || vendor?.provider || "";
	const brand = { id, name: id };
	const rest = match?.[2];
	if (!rest || !vendor || providerBrand(brand).mark !== vendor.mark) {
		return { provider: id, name: chipModelName(brand, title), title };
	}
	// Humanize raw ids, preserving catalog casing, acronyms and snapshot dates.
	const name = rest
		.replace(/(?:^|(?<=[a-z]-))(\d{1,2})-(\d{1,2})\b/i, "$1.$2")
		.replace(/-(?=[a-z])|(?<=[a-z])-(?=\d)/gi, " ")
		.replace(/(^| )[a-z]/g, first => first.toUpperCase());
	return { provider: id, name, title };
}

export interface ModelRef {
	provider: string;
	id: string;
	name?: string;
}

/** A model beside its provider's mark: `chipModelName`, plus a muted `suffix` only where two rows would read alike. */
export interface CompactModelLabel {
	name: string;
	suffix?: string;
}

export function compactModelLabel(model: ModelRef): CompactModelLabel {
	return { name: chipModelName({ id: model.provider, name: model.provider }, modelDisplayName(model)) };
}

/** A label as one string, name then suffix, for a sentence or toast that cannot hold a mark. */
export function compactModelText({ name, suffix }: CompactModelLabel): string {
	return suffix ? `${name} ${suffix}` : name;
}

/** A `provider/id` selector as a `ModelRef`, split at the first slash; `name` is stock's display name when known. */
export function modelRefOf(selector: string, name?: string): ModelRef {
	const slash = selector.indexOf("/");
	return {
		provider: slash > 0 ? selector.slice(0, slash) : "",
		id: selector.slice(slash + 1),
		...(name ? { name } : {}),
	};
}

/** `model` as compact text with its suffix decided among `among` (the list it was picked from), as a picker there names it. */
export function modelTextAmong(model: ModelRef, among: readonly ModelRef[]): string {
	return compactModelText(compactModelLabels(among).get(`${model.provider}/${model.id}`) ?? compactModelLabel(model));
}

const ID_SEPARATOR = /[-_./:@]/;

/** What a row draws before the name: the vendored mark, else the fallback glyph's letter (`ProviderMark`). */
function drawnMark(provider: string): string {
	if (provider === "omp") return "omp";
	return (
		providerBrand({ id: provider, name: provider }).mark ??
		`letter:${(Array.from(provider.trim())[0] ?? "?").toUpperCase()}`
	);
}

/** Each id past the whole-token prefix they all share, its leading separator dropped ("claude-haiku-4-5-20251001" → "20251001"). */
function idTails(ids: readonly string[]): string[] {
	const first = ids[0] ?? "";
	let end = 0;
	while (end < first.length && ids.every(id => id[end] === first[end])) end++;
	while (end > 0 && !ids.every(id => id.length === end || ID_SEPARATOR.test(id[end] ?? ""))) end--;
	return ids.map(id => id.slice(end).replace(/^[-_./:@]+/, ""));
}

/** A dated snapshot's tail ("20251101") as the date it names ("2025-11-01"); any other tail as it is. */
function tailText(tail: string): string {
	const date = /^(\d{4})(\d{2})(\d{2})$/.exec(tail);
	return date ? `${date[1]}-${date[2]}-${date[3]}` : tail;
}

/**
 * The muted words that tell apart models whose names read the same, by id: the part of their ids that differs (a
 * dated snapshot's date, "2025-11-01"; the alias it pins keeps none). Every distinct id stays listed: a pinned
 * snapshot is a choice of its own (Item 197), but two rows must never look alike.
 */
export function sameNameSuffixes(models: readonly { id: string; name?: string }[]): Map<string, string> {
	const groups = new Map<string, string[]>();
	for (const model of models) {
		const key = (model.name || model.id).trim().toLocaleLowerCase();
		const ids = groups.get(key) ?? [];
		if (!ids.includes(model.id)) ids.push(model.id);
		groups.set(key, ids);
	}
	const suffixes = new Map<string, string>();
	for (const ids of groups.values()) {
		if (ids.length < 2) continue;
		const tails = idTails(ids);
		ids.forEach((id, index) => {
			const tail = tails[index] ?? "";
			if (tail) suffixes.set(id, tailText(tail));
		});
	}
	return suffixes;
}

/**
 * Compact labels for a list of models, keyed by `provider/id`. Rows that would look the same (same mark, same name)
 * get the part of their ids that differs as `suffix` ("Haiku 4.5" and "Haiku 4.5 2025-10-01"); the one whose id is the
 * shared part keeps none. The same id under two providers drawn with one mark (openai, openai-codex) is told apart
 * by its provider id.
 */
export function compactModelLabels(models: readonly ModelRef[]): Map<string, CompactModelLabel> {
	const groups = new Map<string, { model: ModelRef; label: CompactModelLabel }[]>();
	const labels = new Map<string, CompactModelLabel>();
	for (const model of models) {
		const selector = `${model.provider}/${model.id}`;
		if (labels.has(selector)) continue;
		const label = compactModelLabel(model);
		labels.set(selector, label);
		const key = `${drawnMark(model.provider)}\n${label.name.toLocaleLowerCase()}`;
		groups.set(key, [...(groups.get(key) ?? []), { model, label }]);
	}
	for (const group of groups.values()) {
		if (group.length < 2) continue;
		const tails = idTails(group.map(entry => entry.model.id));
		group.forEach(({ model, label }, index) => {
			const tail = tails[index] ?? "";
			const shared = tails.filter(other => other === tail).length > 1;
			const suffix = shared ? [model.provider, tailText(tail)].filter(Boolean).join(" ") : tailText(tail);
			if (suffix) label.suffix = suffix;
		});
	}
	return labels;
}

/** Use one collation across hosts regardless of the OS locale. */
export const compareProviderNames = new Intl.Collator("en", { sensitivity: "base", numeric: true }).compare;

export function sortProvidersByName<T extends { id: string; name: string }>(providers: readonly T[]): T[] {
	return [...providers].sort((a, b) => compareProviderNames(a.name, b.name) || compareProviderNames(a.id, b.id));
}

export interface ProviderModels<T> {
	provider: string;
	/** The provider's display name: the group's header. */
	name: string;
	models: T[];
}

export function stockModelCompany(provider: string) {
	return accountListProvider({ kind: "omp" }, provider);
}

export const stockModelKey = (model: ModelRef) => modelListKey(model.id, stockModelCompany(model.provider));

/** Keep the first catalog position, preferring an already chosen route when supplied. */
export function uniqueStockModels<T extends ModelRef>(models: readonly T[], preferred?: (model: T) => boolean): T[] {
	const byKey = new Map<string, T>();
	for (const model of models) {
		const key = stockModelKey(model);
		const previous = byKey.get(key);
		if (!previous || (preferred?.(model) && !preferred(previous))) byKey.set(key, model);
	}
	return [...byKey.values()];
}

export function stockModelHeading(id: string, fallback?: string) {
	return ["anthropic", "google", "openai"].includes(id) ? accountProviderName(id) : (fallback ?? id);
}

export function stockRouteLabel(provider: string) {
	const service = accountRouteLabel({ kind: "omp" }, provider);
	// Numbered keys are distinct routes even when they return exactly the same model IDs.
	return isClaudeKeyProvider(provider) ? `${service} #${provider.split("-")[3] ?? "1"}` : service;
}

/** A short service label where a company heading alone would conceal the route. */
export function stockModelService(provider: string) {
	const company = stockModelCompany(provider);
	return company === "google" || company !== provider ? stockRouteLabel(provider) : undefined;
}

/**
 * The rows of every model list: one group per provider under its display name (`providers`, else its id), providers
 * in `sortProvidersByName` order, each provider's models in the order given. Stock's catalog appends a model a
 * provider discovers later after every other provider's, so listed as given a subscription's models and a router's,
 * each only a mark and a compact name, interleave.
 */
export function groupModelsByProvider<T extends { provider: string }>(
	models: readonly T[],
	providers: readonly { id: string; name: string }[],
	groupBy: "company" | "route" = "company",
): ProviderModels<T>[] {
	const byProvider = new Map<string, T[]>();
	for (const model of models) {
		const key = groupBy === "route" ? model.provider : stockModelCompany(model.provider);
		const list = byProvider.get(key);
		if (list) list.push(model);
		else byProvider.set(key, [model]);
	}
	const names = new Map(providers.map(provider => [provider.id, provider.name]));
	return sortProvidersByName(
		[...byProvider.keys()].map(id => ({
			id,
			name: groupBy === "route" ? (names.get(id) ?? id) : stockModelHeading(id, names.get(id)),
		})),
	).map(({ id, name }) => ({ provider: id, name, models: byProvider.get(id) ?? [] }));
}

export interface MarkArt {
	viewBox: string;
	/** `evenodd` when the source sets it on the root; every path inherits it. */
	evenOdd: boolean;
	paths: readonly string[];
}

/** The `<path>` data of one vendored SVG (these files hold nothing but paths on a 24-unit grid). */
export function parseMark(svg: string): MarkArt {
	const root = /<svg\b[^>]*>/.exec(svg)?.[0] ?? "";
	return {
		viewBox: /viewBox="([^"]+)"/.exec(root)?.[1] ?? "0 0 24 24",
		evenOdd: /fill-rule="evenodd"/.test(root),
		paths: Array.from(svg.matchAll(/<path\b[^>]*?\sd="([^"]+)"/g), match => match[1] ?? ""),
	};
}

const parsed = new Map<MarkId, MarkArt>();

export function markArt(mark: MarkId): MarkArt {
	let art = parsed.get(mark);
	if (!art) {
		art = parseMark(MARK_SOURCES[mark]);
		parsed.set(mark, art);
	}
	return art;
}
