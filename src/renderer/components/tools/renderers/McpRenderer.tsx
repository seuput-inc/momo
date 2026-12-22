import { extractImageDataUrls, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { ResultImages } from "../media/ResultImages";
import type { ToolRendererProps } from "../ToolCard";
import { KeyValueView, ToolResultBody, visibleToolArgs } from "./GenericRenderer";
import { JsonTree } from "./JsonTree";
import { stripMetaTruncation, TruncationNote } from "./output-meta";
import { asRecord, asString, effectiveResultFallback, ToolDetails } from "./tool-frame";

/** Registry prefix every minted MCP tool name carries (stock `MCP_TOOL_NAME_PREFIX`). */
export const MCP_TOOL_NAME_PREFIX = "mcp__";

/**
 * The rest of a name stock `capMCPToolNameLength` cut at 64 characters right after an underscore: 50 kept
 * characters, `_` and an 8-character base-36 hash, so `__` there joins no server and tool. The hash must hold a digit
 * (97% do), which tells it from a Claude Code tool of the same length (`…__navigate`); a hash of letters alone reads
 * as that tool.
 */
const OMP_CUT_NAME = /^[a-z0-9_]{49}__(?=[a-z]*\d)[a-z0-9]{8}$/;

/**
 * An MCP tool's server and tool. omp mints `mcp__<server>_<tool>`, split at the first
 * underscore as stock pi-coding-agent `tools/details/mcp.ts` `parseMCPToolName` does (a
 * renderer copy: the renderer cannot import stock; StockParityRenderers.test.tsx pins it to
 * stock's cases). Claude Code and Momo's direct API join them with two
 * (`mcp__momo__momo_session_read`). omp collapses underscores inside both parts, so a name of
 * its own holds two in a row only before the hash of a cut one (`OMP_CUT_NAME`).
 */
export function parseMcpToolName(name: string): { server: string; tool: string } | null {
	if (!name.startsWith(MCP_TOOL_NAME_PREFIX)) return null;
	const rest = name.slice(MCP_TOOL_NAME_PREFIX.length);
	const double = rest.indexOf("__");
	const underscore = rest.indexOf("_");
	// A cut name's `__` is its first and follows the single underscore that joins its server and tool.
	const cut = double === 49 && underscore < double && OMP_CUT_NAME.test(rest);
	if (double > 0 && double + 2 < rest.length && !cut)
		return { server: rest.slice(0, double), tool: rest.slice(double + 2) };
	if (underscore === -1) return null;
	return { server: rest.slice(0, underscore), tool: rest.slice(underscore + 1) };
}

/**
 * An MCP server's tool (stock pi-coding-agent `ui/tools/mcp.tsx` `mcpPresenter`):
 * the arguments, the text body — a JSON tree when it parses, the error text on
 * failure — any images the server returned, the truncation notice, and the
 * server's `structuredContent` folded as a tree. `MCPToolDetails.rawContent`
 * and `mcpMeta` duplicate the body and stay hidden, as in stock.
 */
export function McpRenderer(props: ToolRendererProps) {
	const { args, isError, livePreview } = props;
	const t = useT();
	const effective = effectiveResultFallback(props);
	const details = resultDetails(effective);
	const { body, truncation } = stripMetaTruncation(resultText(effective), details);
	const provider = asString(details?.providerName);
	const structured = asRecord(details?.structuredContent);
	const images = extractImageDataUrls(effective);
	const shownArgs = visibleToolArgs(args);
	const failed = isError === true || details?.isError === true;
	return (
		<div className="flex flex-col gap-1.5" data-tool-mcp>
			{(provider || Object.keys(shownArgs).length > 0) && (
				<div className="flex flex-col gap-1">
					{provider && (
						<span className="w-fit rounded-(--sc-radius-sm) border border-(--sc-line-strong) px-1 text-sc-xs text-(--sc-text-subtle)">
							{provider}
						</span>
					)}
					{Object.keys(shownArgs).length > 0 && <KeyValueView value={shownArgs} />}
				</div>
			)}
			{effective != null && (images.length === 0 || body.trim()) && <ToolResultBody isError={failed} text={body} />}
			<ResultImages images={images} livePreview={livePreview} />
			{truncation && <TruncationNote notice={truncation} />}
			{structured && Object.keys(structured).length > 0 && (
				<ToolDetails summary={t("tools.mcp.structured")}>
					<JsonTree hideRootKeys={false} label={t("tools.mcp.structured")} value={structured} />
				</ToolDetails>
			)}
		</div>
	);
}
