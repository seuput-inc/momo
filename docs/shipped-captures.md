# Six shipped screens — historical Windows comparison

**Archive status at v0.18.30.** The [nightly workflow](../.github/workflows/e2e-nightly.yml) still reserves `parity=--shipped` for the historical pair **v0.152.0 → v0.153.0**. Neither tag is in the local tag list of the audited checkout. Reproduction requires both refs and their build inputs. The comparison cannot certify v0.18.30. Use the current [work board](work-board-design.md), [work card](work-card-design.md) and [usage](shipped-usage-readers.md) documents for the present behavior.

## How to read the evidence

The [Windows job](../.github/workflows/shipped-capture.yml) builds each tag separately with its own dependencies and Tauri test host. Both runs use the same candidate's Playwright driver and fake omp. The later build also downloads the earlier runtime for a mixed-version host case. The desktop runs in WebView2. The [phone fixture](../e2e/shipped-capture.ts) opens the paired web page in Chromium at 390 × 844 CSS pixels with loopback fixtures. These captures use synthetic profiles and require no physical phone.

The driver selects cases containing `shipped captures`. The [comparison script](../scripts/shipped-capture-report.mjs) checks the app and driver identities in each artifact's `build.json`, requires matching driver commits, reads `cases.json` and counts PNGs. The `shipped-comparison` artifact contains the resulting `comparison.md`, per-tag folders and measurements. Inspect missing cases, failures and the pictures themselves before drawing conclusions.

| Historical case | Minimum images before → after | What the scenario compares |
| --- | ---: | --- |
| [#51 New bot](../e2e/shipped-new-bot.e2e.ts) | 20 → 29 | English and Korean desktop and phone forms, labels, template, handover, import, unavailable host and mixed-version handling. The report requires a reduction in empty form height for each locale and surface. |
| [#52 Work and todos](../e2e/shipped-work.e2e.ts) | 5 → 5 | First visible task before scrolling, progress, activity, and the collapsed and expanded phone strip. These fixtures predate the current chat timeline. |
| [#53 Questions](../e2e/shipped-questions.e2e.ts) | 10 → 20 | Sidebar, bot, board and inbox counts across paired profiles, work while a question is pending, edits, withdrawal, review, sending and separate tool approval. |
| [#43 Composer models](../e2e/shipped-picker.e2e.ts) | 4 → 4 | Korean accessible names and search on the earlier build, provider icons, keyboard focus and filtered models on the later build. |
| [#44 Bot rows and reading size](../e2e/shipped-bot-rows.e2e.ts) | 6 → 6 | Row heights, gaps, avatar spacing, title and detail fonts, prose and code sizes on desktop and phone, including a saved 18 px desktop preference. |
| [#50 Usage](../e2e/shipped-credits.e2e.ts) | 4 → 4 | English and Korean popover and sidebar. Two synthetic accounts each have two bars. The later scenario expects $18.75 on the owning account only and bar edges aligned within one CSS pixel. |

## Earlier design references

The comparison script records a source-derived Orca reference for #44 of 48 px per row, no inter-row gap, 8 px between avatar and text, 13 px title and prose, and 12 px code. Those values are reference geometry. The measurement files from the two runs supply actual Momo dimensions.

The [original protocol and source attributions](https://github.com/seuput-inc/momo/blob/2ffb51e6ec7b31df35d653e7cdfdc0a02c60d515/docs/shipped-captures.md) preserve the historical implementation identifiers, form design references and earlier artifact citation. [Orca source at 0f56430](https://github.com/stablyai/orca/tree/0f56430a6491cafaba0fb5b8683f25318506727b) is MIT licensed, copyright © 2026 Lovecast Inc.
