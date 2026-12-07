/**
 * Dev-harness fixture for Wave A Orca chat UI parity captures (`?chatwave=stream` or `?chatwave=visual`):
 * adds a Wave A reply turn (Brain-icon thinking, verified clickable file-line chips, multi-line code block,
 * and an interactive sandboxed `::orca-visual{...}` card backed by `CHAT_WAVE_VISUAL_HTML`).
 */

export const CHAT_WAVE_VISUAL_FILE = "chat-parity-benchmark.html";

/** Self-contained interactive HTML visual using forwarded `--sc-*` / `--chart-*` theme tokens. */
export const CHAT_WAVE_VISUAL_HTML = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<style>
  body {
    padding: 14px 16px 16px;
    font-family: var(--sc-font-sans, system-ui, sans-serif);
    color: var(--sc-text, #f2f2f2);
    background: transparent;
  }
  .wrap { display: flex; flex-direction: column; gap: 12px; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap; }
  .title { font-size: 13px; font-weight: 600; letter-spacing: -0.01em; color: var(--sc-text); }
  .sub { font-size: 11px; color: var(--sc-text-muted); margin-top: 2px; }
  .tabs { display: inline-flex; gap: 4px; padding: 2px; border-radius: 7px; border: 1px solid var(--sc-line); background: var(--sc-surface-elevated); }
  .tab {
    border: 0; background: transparent; color: var(--sc-text-muted); font: 500 11px/1 var(--sc-font-sans);
    padding: 5px 8px; border-radius: 5px; cursor: pointer;
  }
  .tab[aria-pressed="true"] {
    background: var(--sc-surface-popover); color: var(--sc-text);
    box-shadow: 0 1px 2px rgba(0,0,0,0.14);
  }
  .kpis { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px; }
  .kpi {
    padding: 9px 11px; border-radius: 8px;
    border: 1px solid var(--sc-line); background: var(--sc-surface-elevated);
  }
  .kpi-label { font-size: 11px; color: var(--sc-text-muted); }
  .kpi-val { font: 600 17px/1.25 var(--sc-font-mono); color: var(--sc-text); margin-top: 2px; }
  .kpi-val.ok { color: var(--sc-success); }
  .kpi-val.accent { color: var(--sc-accent); }
  .kpi-note { font-size: 10.5px; color: var(--sc-text-subtle); margin-top: 2px; }
  .chart {
    padding: 11px 12px; border-radius: 8px;
    border: 1px solid var(--sc-line); background: var(--sc-surface-elevated);
    display: flex; flex-direction: column; gap: 8px;
  }
  .chart-head { display: flex; justify-content: space-between; align-items: center; font-size: 11px; color: var(--sc-text-muted); }
  .legend { display: inline-flex; gap: 12px; align-items: center; }
  .dot { display: inline-block; width: 7px; height: 7px; border-radius: 99px; margin-right: 5px; vertical-align: middle; }
  .row { display: grid; grid-template-columns: 164px minmax(0, 1fr) 44px; align-items: center; gap: 10px; font-size: 11.5px; }
  .row-name { color: var(--sc-text-secondary); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .bars { display: flex; flex-direction: column; gap: 3px; }
  .track { height: 6px; border-radius: 99px; background: var(--sc-surface-elevated); overflow: hidden; }
  .fill-before { height: 100%; border-radius: 99px; background: var(--sc-text-subtle); opacity: 0.45; }
  .fill-after { height: 100%; border-radius: 99px; background: var(--chart-1, var(--sc-accent)); }
  .fill-after.g { background: var(--chart-2, var(--sc-success)); }
  .pct { text-align: right; font: 500 11px/1 var(--sc-font-mono); color: var(--sc-text); }
</style>
</head>
<body>
<div class="wrap">
  <div class="top">
    <div>
      <div class="title">Orca Native-Chat Component Parity · Wave A</div>
      <div class="sub">Before (4d046c604) vs Wave A · theme-synced inside sandbox="allow-scripts"</div>
    </div>
    <div class="tabs" role="group" aria-label="View">
      <button class="tab" type="button" data-view="parity" aria-pressed="true">Parity Score</button>
      <button class="tab" type="button" data-view="budget" aria-pressed="false">Bundle Split</button>
    </div>
  </div>
  <div class="kpis">
    <div class="kpi">
      <div class="kpi-label">First-Screen JS Delta</div>
      <div class="kpi-val ok">~0 KB</div>
      <div class="kpi-note">Visual + quote lazy-chunked</div>
    </div>
    <div class="kpi">
      <div class="kpi-label">Iframe Sandbox</div>
      <div class="kpi-val accent">allow-scripts</div>
      <div class="kpi-note">Strict CSP · no network</div>
    </div>
    <div class="kpi">
      <div class="kpi-label">Wave A Unit Tests</div>
      <div class="kpi-val">20+</div>
      <div class="kpi-note">Parser, CSP, tools, quotes</div>
    </div>
  </div>
  <div class="chart">
    <div class="chart-head">
      <span id="chart-caption">Component Craft Coverage (Before vs Wave A)</span>
      <span class="legend">
        <span><span class="dot" style="background:var(--sc-text-subtle);opacity:0.55"></span>4d046c604</span>
        <span><span class="dot" style="background:var(--chart-1,var(--sc-accent))"></span>Wave A</span>
      </span>
    </div>
    <div id="rows"></div>
  </div>
</div>
<script>
(function(){
  var DATA = {
    parity: {
      caption: "Component Craft Coverage (Before vs Wave A)",
      items: [
        { name: "Inline Sandboxed Visuals", before: 6, after: 100, cls: "g" },
        { name: "Tool & Diff Row Rhythm", before: 46, after: 96, cls: "" },
        { name: "Code Header & File Chips", before: 52, after: 95, cls: "" },
        { name: "One-Click Selection Quote", before: 58, after: 98, cls: "g" }
      ]
    },
    budget: {
      caption: "Lazy-Loaded Share of Wave A Feature Weight",
      items: [
        { name: "InlineVisualCard + Shell", before: 0, after: 92, cls: "g" },
        { name: "Inert HTML Code Preview", before: 0, after: 100, cls: "g" },
        { name: "SelectionQuotePopover", before: 100, after: 100, cls: "" },
        { name: "Eager Directive Fast-Path", before: 10, after: 8, cls: "" }
      ]
    }
  };
  var rowsEl = document.getElementById("rows");
  var capEl = document.getElementById("chart-caption");
  function render(key) {
    var d = DATA[key] || DATA.parity;
    capEl.textContent = d.caption;
    rowsEl.innerHTML = d.items.map(function(item){
      return '<div class="row">'
        + '<div class="row-name">' + item.name + '</div>'
        + '<div class="bars">'
        + '<div class="track"><div class="fill-before" style="width:' + item.before + '%"></div></div>'
        + '<div class="track"><div class="fill-after ' + item.cls + '" style="width:' + item.after + '%"></div></div>'
        + '</div>'
        + '<div class="pct">' + item.after + '%</div>'
        + '</div>';
    }).join("");
  }
  render("parity");
  Array.prototype.forEach.call(document.querySelectorAll(".tab"), function(btn){
    btn.addEventListener("click", function(){
      var key = btn.getAttribute("data-view");
      Array.prototype.forEach.call(document.querySelectorAll(".tab"), function(b){
        b.setAttribute("aria-pressed", b === btn ? "true" : "false");
      });
      render(key);
    });
  });
})();
</script>
</body>
</html>`;

export function chatWaveMessages(base: number): Record<string, unknown>[] {
	return [
		{
			role: "assistant",
			content: [
				{
					type: "thinking",
					thinking:
						'Comparing `src/renderer/components/tools/ToolCard.tsx:76` against Orca\'s single-line tool disclosure.\n\n- Align file path chips and right-side duration/diff metrics\n- Isolate inline visuals in a `sandbox="allow-scripts"` iframe with theme forwarding',
				},
				{
					type: "text",
					text: [
						"Updated the chat stream components in `src/renderer/components/chat/CodeBlock.tsx:109` and `src/renderer/components/tools/ToolCard.tsx:251`.",
						"",
						"```tsx",
						"export function InlineVisualFrame({ html, title }: VisualFrameProps) {",
						'  return <iframe sandbox="allow-scripts" referrerPolicy="no-referrer" srcDoc={html} title={title} />;',
						"}",
						"```",
						"",
						`::orca-visual{file="${CHAT_WAVE_VISUAL_FILE}" title="Wave A Chat UI Telemetry"}`,
					].join("\n"),
				},
			],
			stopReason: "stop",
			model: "claude-sonnet-5-5",
			provider: "anthropic",
			timestamp: base,
		},
	];
}

/** Dev-harness Wave B1 showcase (`?chatwave=waveb-cards`): bot offer + added connector cards in transcript. */
export function chatWaveBCardMessages(base: number): Record<string, unknown>[] {
	const offerArgs = {
		action: "offer",
		name: "Design QA Bot",
		text: "Audits UI parity diffs across Dark and Light themes and flags contrast or layout regressions automatically.",
	};
	const mcpArgs = {
		action: "extensions.install_mcp",
		args: { name: "figma-design-tokens" },
	};
	return [
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: "I prepared a dedicated QA bot offer and connected the Figma MCP server so design parity checks can run continuously.",
				},
				{ type: "toolCall", id: "call-waveb-offer", name: "momo_bot", arguments: offerArgs },
				{ type: "toolCall", id: "call-waveb-mcp", name: "momo_app", arguments: mcpArgs },
			],
			stopReason: "toolUse",
			model: "claude-sonnet-5-5",
			provider: "anthropic",
			timestamp: base,
		},
		{
			role: "toolResult",
			toolCallId: "call-waveb-offer",
			toolName: "momo_bot",
			content: [{ type: "text", text: "Offered bot Design QA Bot." }],
			isError: false,
			timestamp: base + 800,
		},
		{
			role: "toolResult",
			toolCallId: "call-waveb-mcp",
			toolName: "momo_app",
			content: [{ type: "text", text: "Installed figma-design-tokens (needs a sign-in)." }],
			isError: false,
			timestamp: base + 1_400,
		},
	];
}

/** Dev-harness Wave B2 showcase (`?chatwave=waveb-subagents`): completed + review subagent runs in transcript. */
export function chatWaveBSubagentMessages(base: number): Record<string, unknown>[] {
	const taskArgs = {
		agent: "explore",
		name: "UI Parity Audit",
		description: "Audit Wave B chat components and contrast tokens",
		tasks: [
			{ id: "Explore-UI", description: "Inspect PromptCard, BotCards, and composer popovers" },
			{ id: "Audit-A11y", description: "Verify WCAG contrast & keyboard focus order" },
		],
	};
	return [
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: "Dispatched parallel subagents to audit the chat cards and verify token contrast before running the approval-gated test suite.",
				},
				{ type: "toolCall", id: "call-waveb-task", name: "task", arguments: taskArgs },
			],
			stopReason: "toolUse",
			model: "claude-sonnet-5-5",
			provider: "anthropic",
			timestamp: base,
		},
		{
			role: "toolResult",
			toolCallId: "call-waveb-task",
			toolName: "task",
			content: [{ type: "text", text: "2 subagents completed in 6.4s" }],
			details: {
				totalDurationMs: 6420,
				results: [
					{
						id: "Explore-UI",
						agent: "explore",
						description: "Inspect PromptCard, BotCards, and composer popovers",
						exitCode: 0,
						durationMs: 4820,
						requests: 3,
						toolCount: 8,
						contextTokens: 14_200,
						contextWindow: 200_000,
						resolvedModel: "claude-sonnet-5-5",
						usage: { cost: { total: 0.14 } },
						output:
							"Audited 9 renderer components across dialogs/, chat/work/, and layout/composer/.\n- Migrated TaskRenderer to the shared surface tokens\n- Unified PromptCard & BotCards framing via ChatCardFrame\n- ContextUsagePopover preserves 16px ring geometry and zero textContent",
					},
					{
						id: "Audit-A11y",
						agent: "reviewer",
						description: "Verify WCAG contrast & keyboard focus order",
						exitCode: 0,
						durationMs: 6420,
						requests: 2,
						toolCount: 5,
						contextTokens: 9_800,
						contextWindow: 200_000,
						resolvedModel: "claude-sonnet-5-5",
						usage: { cost: { total: 0.09 } },
						extractedToolData: {
							yield: [
								{
									type: "review",
									data: {
										overall_correctness: "correct",
										confidence: 0.96,
										explanation:
											"Keyboard roving focus, ARIA roles, and soft-surface text tokens pass across Light and Dark themes.",
										findings: [
											{
												priority: "P2",
												title: "Verify truncated completion paths on 360px mobile viewports",
												body: "Long file paths should keep their basename legible inside the completion menu on narrow screens.",
												confidence: 0.88,
												file_path: "src/renderer/components/layout/composer/CompletionList.tsx",
												line_start: 138,
												line_end: 146,
											},
										],
									},
								},
							],
						},
					},
				],
			},
			isError: false,
			timestamp: base + 6_420,
		},
	];
}

/** Fixture answers for `web_peek` in the dev harness (Wave C link preview showcase). */
export const WAVE_C_WEB_PEEKS: Record<string, { title: string; description: string; siteName: string }> = {
	"https://docs.orca.dev/native-chat/viewport": {
		title: "Native Chat Viewport & Scrub Rail — Architecture Guide",
		description:
			"Gesture-vetoed tail anchoring, hover-awakened turn scrub rails, unread new-rows markers, and zero-jank virtualized scroll budgets.",
		siteName: "Orca Docs",
	},
	"https://developer.mozilla.org/ko/docs/Web/CSS/Reference/Properties/word-break": {
		title: "word-break - CSS: 계단식 스타일 시트 | MDN 웹 문서",
		description:
			"CSS word-break 속성은 텍스트가 콘텐츠 박스 밖으로 넘칠 때 줄을 어디서 바꿀지 지정합니다. keep-all은 한국어·중국어·일본어 텍스트에서 단어 중간 줄바꿈을 막습니다.",
		siteName: "MDN 웹 문서 (Mozilla Developer Network)",
	},
	"https://example.com/docs": {
		title: "Momo Developer Documentation",
		description: "Architecture notes, design tokens, and cross-surface parity rules for desktop and paired views.",
		siteName: "Momo Docs",
	},
};

/** Fixture answer for `github.item_peek` in the dev harness (Wave C GitHub link preview showcase). */
export function waveCGithubItemPeek(request: Record<string, unknown>) {
	const number = typeof request.number === "number" ? request.number : 412;
	const repo = typeof request.repo === "string" ? request.repo : "seuput-inc/momo";
	return {
		number,
		title: "Polish viewport navigation rail, unread jump pill, and rich link previews",
		state: "OPEN",
		isPr: true,
		isDraft: false,
		author: "seuput",
		comments: 7,
		url: `https://github.com/${repo}/pull/${number}`,
		updatedAt: "2026-10-17T09:12:00Z",
	};
}

/** Dev-harness Wave C1 showcase (`?chatwave=wavec-rail`): multi-turn transcript for viewport rail + unread jump pill. */
export function chatWaveCRailMessages(base: number): Record<string, unknown>[] {
	const MINUTE = 60_000;
	const pairs: Array<[string, string]> = [
		[
			"Audit the virtualized scroll container in ChatStream.tsx and check gesture-vetoed tail anchoring.",
			"Verified `shouldRePinTranscript` and `isTranscriptAtLiveEdge`. Upward wheel and touch gestures revoke tail following cleanly without layout jitter.",
		],
		[
			"Compare Momo's ConversationNavigator ticks against Orca's NativeChatMessageRail wake behavior.",
			"Orca dims the rail at rest (`opacity: 0.4`), wakes it imperatively via `data-awake` during scroll, and forwards wheel events over the rail directly to the scroller.",
		],
		[
			"Should the rail hover card preview only the prompt or also include a short reply excerpt?",
			"Including a two-line muted excerpt of the assistant's reply below the user prompt makes scanning long sessions much faster without opening the filter list.",
		],
		[
			"Check the unread new-rows floating jump pill when messages arrive while scrolled up.",
			"Tracking newly arrived finalized rows after unpinning lets the floating glass pill surface a calm unread count badge (`+N New`) alongside the down arrow.",
		],
		[
			"Make sure reduced-motion and software compositing disable rail wake fades and pill slides.",
			"All rail and pill transitions read `--sc-duration-fast` / `--sc-duration-instant` and only animate `opacity`, `translate`, and `scale` per `motion-system.test.ts`.",
		],
		[
			"Verify the prompt filter popover (`Your messages`) still opens lazily from the rail.",
			"Confirmed: `PromptListPanel.tsx` stays behind `lazyChunk` and now also opens from `Alt+ArrowDown` on any focused rail tick.",
		],
		[
			"Check how the inline unread divider (`New`) separates messages that arrived while away.",
			"Upgraded `.omp-transcript-new` to a centered unread hairline pill with `--sc-unread` accents and a polite screen-reader announcement.",
		],
		[
			"Confirm the first-screen JS bundle stays strictly under WEB_FIRST_SCREEN_JS_BYTES.",
			"Measured eager delta stays lean because `LinkPeekCard`, `PromptListPanel`, and `SelectionQuotePopover` remain lazy chunks.",
		],
	];
	const messages: Record<string, unknown>[] = [];
	pairs.forEach(([prompt, reply], index) => {
		const ts = base + index * 2 * MINUTE;
		messages.push(
			{
				role: "user",
				content: [{ type: "text", text: prompt }],
				timestamp: ts,
			},
			{
				role: "assistant",
				content: [{ type: "text", text: reply }],
				stopReason: "stop",
				model: "claude-sonnet-5-5",
				provider: "anthropic",
				timestamp: ts + 30_000,
			},
		);
	});
	return messages;
}

/** Dev-harness Wave C2 showcase (`?chatwave=wavec-polish`): turn dividers, rich link previews, message actions & error notice. */
export function chatWaveCPolishMessages(base: number): Record<string, unknown>[] {
	const MINUTE = 60_000;
	return [
		{
			role: "compactionSummary",
			shortSummary: "Preserved viewport rail invariants, contrast floors, and bundle budget guardrails.",
			summary:
				"Archived 34 earlier planning turns covering Wave A inline visuals, Wave B prompt cards, and virtualizer sizing measurements.",
			method: "remote",
			tokensBefore: 184_000,
			tokensAfter: 18_400,
			timestamp: base,
		},
		{
			role: "branchSummary",
			summary: "Branched from main transcript to validate hover-revealed link cards and keyboard action bars.",
			timestamp: base + MINUTE,
		},
		{
			role: "custom",
			customType: "handoff",
			display: true,
			content:
				"<handoff-context>Handed off Wave C visual verification for Dark and Light themes at 2x Retina scale.</handoff-context>",
			timestamp: base + 2 * MINUTE,
		},
		{
			role: "user",
			content: [
				{
					type: "text",
					text: "Review the viewport architecture docs and PR #412, then check the error banner layout.",
				},
			],
			timestamp: base + 3 * MINUTE,
		},
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: [
						"Reviewed the viewport spec in [Orca Viewport Guide](https://docs.orca.dev/native-chat/viewport) and cross-checked [PR #412](https://github.com/seuput-inc/momo/pull/412).",
						"",
						"Hover either link to inspect the structured preview card, or hover this reply to test the compact floating Copy / Quote / Branch action bar.",
					].join("\n"),
				},
			],
			stopReason: "stop",
			model: "claude-sonnet-5-5",
			provider: "anthropic",
			timestamp: base + 3 * MINUTE + 25_000,
		},
		{
			role: "user",
			content: [{ type: "text", text: "Run the final rate-limit recovery check." }],
			timestamp: base + 4 * MINUTE,
		},
		{
			role: "assistant",
			content: [{ type: "text", text: "Started the verification pass before the provider quota tripped." }],
			stopReason: "error",
			errorMessage: "429 usage limit reached for this account\nRequest-Id: req_wavec_429_retry_01\nRetry-After: 45s",
			model: "claude-sonnet-5-5",
			provider: "anthropic",
			timestamp: base + 4 * MINUTE + 15_000,
		},
	];
}

/**
 * Dev-harness Korean chat (`?chatwave=ko-files&lang=ko`): a prompt with attached files, and a reply with paragraphs,
 * a table, a long URL and code mixed into Hangul, links that peek and files it names. The `:root:lang(ko)` reading
 * rules (leading, word-boundary wrapping) and the file and link cards are measured on it.
 */
export function chatKoFilesMessages(base: number): Record<string, unknown>[] {
	return [
		{
			role: "user",
			content: [
				{
					type: "text",
					text: [
						"첨부한 디자인 감사 보고서와 측정 시트를 확인하고, 한국어 채팅의 행간과 줄바꿈이 어절 단위로 자연스럽게 이어지는지 390px 화면에서도 점검해 주세요. https://github.com/seuput-inc/momo/blob/dev/src/renderer/styles/components.css#L2735-L2740 이 규칙이 실제로 켜지는지도 봐 주세요.",
						"",
						"@docs/design-loop/2026-12-07-한국어-타이포그래피-실측-감사-보고서-최종본-v3.pdf @src/renderer/dev-harness/fixtures/very-long-measurement-sheet-for-mobile-and-desktop-viewports.csv",
					].join("\n"),
				},
			],
			timestamp: base,
		},
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: [
						"확인했습니다. `:root:lang(ko)` 규칙은 문서 루트의 언어가 한국어일 때만 적용되는데, 지금까지는 `<html lang>`이 영어로 고정되어 있어서 어시스턴트 응답의 넉넉한 행간과 어절 단위 줄바꿈이 한 번도 켜지지 않았습니다.",
						"",
						"긴 토큰이 섞인 문단도 넘치지 않아야 합니다: src/renderer/components/tools/media/FileCard.tsx 와 https://developer.mozilla.org/ko/docs/Web/CSS/Reference/Properties/word-break?utm_source=momo-design-loop-r19-measurement 같은 주소, 그리고 `useLayoutEffect(() => { document.documentElement.lang = lang; }, [lang])` 같은 인라인 코드가 한 줄에 함께 놓여도 화면 밖으로 밀려나지 않습니다.",
						"",
						"참고 자료는 [MDN의 word-break 문서](https://developer.mozilla.org/ko/docs/Web/CSS/Reference/Properties/word-break)와 [PR #412](https://github.com/seuput-inc/momo/pull/412)입니다.",
						"",
						"| 항목 | 이전 | 이후 | 비고 |",
						"|---|---|---|---|",
						"| 어시스턴트 본문 행간 | 기본 행간 | 넉넉한 행간 | 한국어에서만 적용 |",
						"| 사용자 버블 줄바꿈 | 음절 단위로 끊김 | 어절 단위 유지 | 긴 경로는 그대로 끊김 |",
						"| 표 셀 | 단어 중간 줄바꿈 | 어절 단위 유지 | 넓은 표는 가로 스크롤 |",
						"",
						"측정 결과는 `docs/design-loop/r19/한국어-채팅-행간-및-줄바꿈-측정-결과-1400px-390px.pdf`와 `docs/design-loop/r19/link-and-file-card-measurements.xlsx`에 정리했습니다.",
					].join("\n"),
				},
			],
			stopReason: "stop",
			model: "claude-sonnet-5-5",
			provider: "anthropic",
			timestamp: base + 40_000,
		},
	];
}

/** A drawn stand-in for a screenshot: a titled window in one hue, so each picture of a gallery reads apart. */
function galleryShot(title: string, hue: number): string {
	const svg = [
		'<svg xmlns="http://www.w3.org/2000/svg" width="960" height="600" viewBox="0 0 960 600">',
		`<rect width="960" height="600" fill="hsl(${hue} 30% 16%)"/>`,
		`<rect x="0" y="0" width="960" height="56" fill="hsl(${hue} 30% 22%)"/>`,
		`<rect x="0" y="56" width="220" height="544" fill="hsl(${hue} 30% 19%)"/>`,
		...[0, 1, 2, 3, 4].map(
			row =>
				`<rect x="24" y="${96 + row * 44}" width="${172 - row * 18}" height="14" rx="7" fill="hsl(${hue} 30% 34%)"/>`,
		),
		`<rect x="260" y="104" width="640" height="200" rx="14" fill="hsl(${hue} 55% 46%)"/>`,
		...[0, 1, 2].map(
			column =>
				`<rect x="${260 + column * 220}" y="340" width="200" height="200" rx="14" fill="hsl(${hue} 30% 26%)"/>`,
		),
		`<text x="32" y="36" font-family="system-ui, sans-serif" font-size="20" font-weight="600" fill="hsl(${hue} 60% 88%)">${title}</text>`,
		"</svg>",
	].join("");
	return `data:image/svg+xml;base64,${btoa(svg)}`;
}

/**
 * Dev-harness picture gallery (`?chatwave=gallery`): one reply whose pictures sit apart, between its paragraphs and
 * inside its list, as an agent shows the screens it changed. Any of them opens the viewer on all of them.
 */
export function chatGalleryMessages(base: number): Record<string, unknown>[] {
	return [
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: [
						"The four screens after the change, in the order a person meets them.",
						"",
						`![Sign in](${galleryShot("Sign in", 215)})`,
						"",
						"After signing in the home list opens:",
						"",
						`- The project list: ![Projects home](${galleryShot("Projects home", 150)})`,
						`- One project open: ![Project view](${galleryShot("Project view", 28)})`,
						"",
						"Settings kept its layout; only the header moved.",
						"",
						`![Settings](${galleryShot("Settings", 280)})`,
					].join("\n"),
				},
			],
			stopReason: "stop",
			model: "claude-sonnet-5-5",
			provider: "anthropic",
			timestamp: base,
		},
	];
}
