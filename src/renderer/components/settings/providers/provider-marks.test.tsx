import { existsSync } from "node:fs";
import { join } from "node:path";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { INSTALLED_OMP_ROOT, readStockFacts } from "../../../../../scripts/omp-bump/dictionaries";
import { ModelLabel } from "../ModelLabel";
import { loadMoreMarks, markArt } from "./mark-art";
import { MORE_MARKS } from "./more-marks";
import { ProviderMark } from "./ProviderMark";
import {
	FALLBACK_PROVIDER_IDS,
	FIRST_MARKS,
	type MarkId,
	PROVIDER_BRANDS,
	providerBrand,
	sortProvidersByName,
} from "./provider-marks";

/** Provider ids across stock versions: the auth policies (`/login`) plus the model catalog's providers. */
const STOCK_PROVIDER_IDS: readonly string[] = [
	"abliteration",
	"aiand",
	"aimlapi",
	"alibaba-coding-plan",
	"alibaba-token-plan",
	"amazon-bedrock",
	"anthropic",
	"anthropic-long-lived",
	"antigravity-cli",
	"apple",
	"arkanecloud",
	"azure",
	"baseten",
	"bedrock-mantle",
	"bifrost",
	"cerebras",
	"charm-hyper",
	"chutes",
	"cline-pass",
	"cloudflare-ai-gateway",
	"cloudflare-workers-ai",
	"commandcode",
	"coralbricks",
	"coralbricks-subscription",
	"coreweave",
	"cursor",
	"deepinfra",
	"deepseek",
	"devin",
	"devin-cli",
	"devin-windsurf",
	"exa",
	"factory-droid",
	"firepass",
	"fireworks",
	"fireworks-nexus",
	"github-copilot",
	"gitlab-duo",
	"gitlab-duo-agent",
	"gmi-cloud",
	"google",
	"google-ai-ultra",
	"google-antigravity",
	"google-gemini-cli",
	"google-vertex",
	"groq",
	"helmcode",
	"huggingface",
	"inception",
	"kagi",
	"kilo",
	"kimi-code",
	"kimi-code-global",
	"kiro",
	"liquid",
	"litellm",
	"llama.cpp",
	"lm-studio",
	"local",
	"meta",
	"minimax",
	"minimax-cn",
	"minimax-code",
	"minimax-code-cn",
	"mistral",
	"modal",
	"modular",
	"moonshot",
	"muse-code",
	"nace",
	"nanogpt",
	"neuralwatt",
	"novita",
	"nvidia",
	"ollama",
	"ollama-cloud",
	"openai",
	"openai-codex",
	"openai-codex-device",
	"opencode-go",
	"opencode-zen",
	"openrouter",
	"otari",
	"parallel",
	"perplexity",
	"qianfan",
	"qwen-portal",
	"refuseless",
	"sakana",
	"sambanova",
	"sarvam",
	"scaleway",
	"siliconflow",
	"siliconflow-cn",
	"singularityapi-dev",
	"singularityapi-tech",
	"snowflake",
	"stencil",
	"stepfun",
	"stepfun-cn",
	"stepfun-plan",
	"stepfun-plan-cn",
	"subq",
	"synthetic",
	"tavily",
	"together",
	"typesafe",
	"umans",
	"venice",
	"vercel-ai-gateway",
	"verda",
	"vllm",
	"wafer-serverless",
	"web",
	"xai",
	"xai-oauth",
	"xiaomi",
	"xiaomi-token-plan-ams",
	"xiaomi-token-plan-cn",
	"xiaomi-token-plan-sgp",
	"yolo-auto",
	"zai",
	"zai-coding-plan",
	"zenmux",
	"zhipu-coding-plan",
];

describe("provider marks", () => {
	it("resolves every stock provider id to a vendored mark or to a deliberate fallback", () => {
		for (const id of STOCK_PROVIDER_IDS) {
			const known = id in PROVIDER_BRANDS;
			const fallback = FALLBACK_PROVIDER_IDS.includes(id);
			expect(known !== fallback, `${id}: needs exactly one of a mark and a fallback entry`).toBe(true);
			if (known) expect(providerBrand({ id, name: id }).mark, id).not.toBeNull();
			else expect(providerBrand({ id, name: id }).mark, id).toBeNull();
		}
	});

	it("keeps no entry for an id stock does not list", () => {
		for (const id of [...Object.keys(PROVIDER_BRANDS), ...FALLBACK_PROVIDER_IDS]) {
			expect(STOCK_PROVIDER_IDS, id).toContain(id);
		}
	});

	// Read as `bun scripts/omp-bump/extract.ts --check` reads any omp: its `/login` providers and catalog providers.
	it.skipIf(!existsSync(join(INSTALLED_OMP_ROOT, "package.json")))(
		"covers every id of the installed stock omp",
		() => {
			// Provider coverage is independent of stock's system-prompt template and settings schema.
			const ids = readStockFacts(INSTALLED_OMP_ROOT, "providers");
			expect(ids.length).toBeGreaterThan(50);
			expect(ids.filter(id => !STOCK_PROVIDER_IDS.includes(id))).toEqual([]);
		},
		60_000,
	);

	it("names every company's marks the way the brand covers them: the big names have the real symbol", () => {
		const marks = (ids: string[]) => ids.map(id => providerBrand({ id, name: id }).mark);
		expect(
			marks(["anthropic", "openai", "openai-codex", "google", "xai", "deepseek", "openrouter", "mistral"]),
		).toEqual(["anthropic", "openai", "openai", "gemini", "xai", "deepseek", "openrouter", "mistral"]);
		// Google AI Ultra's sign-in (omp 19.4.10, `logo "google"`) draws Gemini's symbol like the Gemini API key.
		expect(marks(["google-ai-ultra", "google"])).toEqual(["gemini", "gemini"]);
		expect(marks(["fireworks-nexus", "fireworks"])).toEqual(["fireworks", "fireworks"]);
		expect(marks(["stepfun-cn", "stepfun-plan", "stepfun-plan-cn"])).toEqual(["stepfun", "stepfun", "stepfun"]);
		expect(providerBrand({ id: "google-ai-ultra", name: "x" }).company).toBe(
			providerBrand({ id: "google", name: "x" }).company,
		);
		expect(marks(["meta", "github-copilot", "cursor", "ollama", "lm-studio"])).toEqual([
			"meta",
			"githubcopilot",
			"cursor",
			"ollama",
			"lmstudio",
		]);
	});

	it("keeps the place of a mark that loads later, then draws it", async () => {
		const html = () => renderToStaticMarkup(<ProviderMark provider={{ id: "ollama", name: "Ollama" }} />);
		expect(html()).toContain('data-provider-mark="ollama"');
		expect(html()).not.toContain("<path");
		await loadMoreMarks();
		expect(html()).toContain("<path");
	});

	it("uses every vendored mark at least once and parses each into paths", async () => {
		await loadMoreMarks();
		const sources: Record<string, string> = { ...FIRST_MARKS, ...MORE_MARKS };
		const used = new Set<MarkId>(Object.values(PROVIDER_BRANDS).map(brand => brand.mark));
		for (const mark of Object.keys(sources) as MarkId[]) {
			expect(used.has(mark), `${mark} is vendored but no provider uses it`).toBe(true);
			const art = markArt(mark);
			if (!art) throw new Error(`${mark} has no symbol`);
			expect(art.viewBox, mark).toBe("0 0 24 24");
			expect(art.paths.length, mark).toBeGreaterThan(0);
			expect(sources[mark], mark).toContain('fill="currentColor"');
		}
	});

	it("draws the vendored symbol in the text color, never a fixed color", () => {
		const html = renderToStaticMarkup(<ProviderMark provider={{ id: "anthropic", name: "Anthropic" }} />);
		expect(html).toContain('data-provider-mark="anthropic"');
		expect(html).toContain('fill="currentColor"');
		expect(html).not.toMatch(/#[0-9a-f]{3,6}/i);
		const antigravity = renderToStaticMarkup(
			<ProviderMark provider={{ id: "antigravity-cli", name: "Antigravity CLI" }} />,
		);
		expect(antigravity).toContain('data-provider-mark="antigravity"');
		expect(providerBrand({ id: "antigravity-cli", name: "Antigravity CLI" }).company).toBe("Google");
	});

	it("falls back to the first letter in a hairline square for an unknown id or a custom endpoint", () => {
		const unknown = renderToStaticMarkup(<ProviderMark provider={{ id: "acme-gateway", name: "Acme Gateway" }} />);
		expect(unknown).toContain('data-provider-mark="fallback"');
		expect(unknown).toContain(">A<");
		expect(unknown).toContain("border");
		expect(unknown).not.toContain("<svg");
		// A custom endpoint that borrows a stock id still gets the neutral glyph.
		const custom = renderToStaticMarkup(<ProviderMark neutral provider={{ id: "openai", name: "openai" }} />);
		expect(custom).toContain('data-provider-mark="fallback"');
	});

	it("omits the default size-5 slot when a caller supplies a sizing utility, for both symbols and fallback squares (#108)", () => {
		const defaultMark = renderToStaticMarkup(<ProviderMark provider={{ id: "anthropic", name: "Anthropic" }} />);
		expect(defaultMark).toContain("size-5");

		const spacedMark = renderToStaticMarkup(
			<ProviderMark className="mt-0.5" provider={{ id: "anthropic", name: "Anthropic" }} />,
		);
		expect(spacedMark).toContain("size-5");
		expect(spacedMark).toContain("mt-0.5");

		for (const sizeClass of ["size-4", "size-(--sc-icon-md)"]) {
			const symbol = renderToStaticMarkup(
				<ProviderMark className={sizeClass} provider={{ id: "anthropic", name: "Anthropic" }} />,
			);
			expect(symbol).toContain(sizeClass);
			expect(symbol).not.toContain("size-5");

			const fallback = renderToStaticMarkup(
				<ProviderMark className={sizeClass} provider={{ id: "acme-gateway", name: "Acme Gateway" }} />,
			);
			expect(fallback).toContain('data-provider-mark="fallback"');
			expect(fallback).toContain(sizeClass);
			expect(fallback).not.toContain("size-5");
		}

		const modelKnown = renderToStaticMarkup(<ModelLabel label={{ name: "Opus 5.5" }} provider="anthropic" />);
		expect(modelKnown).toContain("size-4");
		expect(modelKnown).not.toContain("size-5");

		const modelFallback = renderToStaticMarkup(<ModelLabel label={{ name: "Custom 1" }} provider="acme-gateway" />);
		expect(modelFallback).toContain('data-provider-mark="fallback"');
		expect(modelFallback).toContain("size-4");
		expect(modelFallback).not.toContain("size-5");
	});
});

describe("sortProvidersByName", () => {
	const row = (id: string, name: string) => ({ id, name });

	it("sorts by display name even when a provider belongs to another brand", () => {
		const sorted = sortProvidersByName([
			row("openai-codex", "OpenAI Codex"),
			row("google", "Google"),
			row("anthropic", "Anthropic"),
			row("google-gemini-cli", "Google Gemini CLI"),
			row("openai", "OpenAI"),
			row("deepseek", "DeepSeek"),
			row("github-copilot", "aCopilot"),
		]);
		expect(sorted.map(provider => provider.id)).toEqual([
			"github-copilot",
			"anthropic",
			"deepseek",
			"google",
			"google-gemini-cli",
			"openai",
			"openai-codex",
		]);
	});

	it("places a provider with no brand by its own name among the companies", () => {
		const sorted = sortProvidersByName([row("zeta", "Zeta"), row("acme", "Acme Gateway"), row("meta", "Meta")]);
		expect(sorted.map(provider => provider.id)).toEqual(["acme", "meta", "zeta"]);
	});

	it("does not depend on the order the catalog arrives in", () => {
		const input = [row("groq", "Groq"), row("anthropic", "Anthropic"), row("xai", "xAI")];
		expect(sortProvidersByName(input)).toEqual(sortProvidersByName([...input].reverse()));
	});
});

it.each([
	["claude_code", "anthropic"],
	["anthropic-api-key-2", "anthropic"],
	["codex", "openai"],
	["open_ai", "openai"],
	["open_router", "openrouter"],
	["google-ai-ultra", "gemini"],
	["google-gemini-cli", "gemini"],
	["antigravity", "antigravity"],
	["google-antigravity", "antigravity"],
])("draws the service mark for %s", (id, mark) => {
	expect(renderToStaticMarkup(<ProviderMark provider={{ id, name: id }} />)).toContain(`data-provider-mark="${mark}"`);
});
it("draws the OMP symbol on a profile without a provider, preserving custom endpoints", () => {
	const provider = { id: "omp", name: "Profile" };
	expect(renderToStaticMarkup(<ProviderMark provider={provider} />)).toContain("data-omp-mark");
	expect(renderToStaticMarkup(<ProviderMark neutral provider={provider} />)).toContain(
		'data-provider-mark="fallback"',
	);
});
