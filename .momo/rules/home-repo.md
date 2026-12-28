---
description: "Momo rules: the home repo page (a private GitHub repository of Markdown knowledge): onboarding, the three panes, wiki links, the editor and its split preview, unlinked mentions, the knowledge graph, the inbox, conflicts, ⌘K, what stays off the first screen. Read before changing these files."
globs:
  - "src/renderer/components/home-repo/**"
  - "src/renderer/stores/home-repo*"
  - "src/renderer/locales/home-repo.ts"
  - "src/renderer/styles/home-repo.css"
  - "src/renderer/styles/home-repo-editor.css"
  - "src/renderer/dev-harness/fixture-home-repo.ts"
  - "e2e/home-repo*"
---
# The home repo page

The contract is `src/shared/home-repo.ts` (`homeRepo.read/manage/save/onChanged`). The native service (`native/momo/crates/services/src/home_repo`) owns the repository, the index, the firewall and the curator. The page never reads files or runs Git.

## Owner's rules

- **Dense, and no filler.** No introductions, hints or cards inside cards. State is an icon, a count or one short line.
- **Unconnected, the page is two buttons**: connect an existing private GitHub repo, create a private one. A missing GitHub sign-in shows the app's own sign-in (`GithubSignIn`) in place, and the chosen way goes on after it. A public repo is refused where it was named. A paired page cannot connect, create, organize or disconnect (`mayConnect`): the service takes those from the computer alone.
- **Nothing waits for approval.** The curator applies proposals by itself. The inbox shows what waits with **Apply proposals**, conflicts and gaps. The history shows every commit with its changes and an **Undo** that makes a reversing commit. Never add an approve step.

## Organizing a blocked repository

- Only a failed desktop connection with a firewall file list offers **사서가 호환 레포로 정리·연결** directly below it. Editing the repository clears that offer. A blocked sync, a public repository and paired pages never offer it.
- The native service rechecks the private source and reads its blocked snapshot by object ID without checkout or writes. Create a separate private repository on the signed-in account, verify its new ID and empty branch, and copy only locally sanitized Markdown into a fresh history. Keep the standard instructions and ignore file. Never use source paths as destinations. List excluded files by anonymous counts in `archive/legacy-files.md`.
- Check each commit against the 1 MiB batch limit, verify the resulting tree, recheck identities and push without force. Only a confirmed private tip can become the active selection and enter the normal paired binding exchange. Covered by `home_repo/service/tests/organize.rs` and the desktop, paired and phone onboarding tests.

## Verified learning

- The desktop publishes the current pool generation beside each observed tab row. Only a matching generation, process, account, lane, folder and grant may carry a provisional CLI turn across its first real session ID. Keep support for older rows with the generation inside the row.
- User chats, bot chats and project workers can learn from a successful local source, configuration or document edit followed by a foreground verification on unchanged inputs. Check native events in the originating lane. Never treat replayed messages, tool names from another server, worker claims, background acknowledgements or failing output as proof. Session receipts cannot skip tests or admit a command through the CLI cache.
- Distill the final successful answer locally. Keep the problem, cause, solution or steps and reported verification scope from Korean and English prose, lists and tables. Exclude commands, conversations, credentials and private identifiers from inference. A repeated procedure needs two independent verified executions before promotion to a linked skill. Replaying one execution cannot count twice.
- On every supported agent backend, a completed answer without a check may yield one scoped observation with a concrete finding, decision and rationale, or completed procedure. Use only the current live turn. Keep the evidence explicit in Markdown and give it low confidence. No failed, pending or stale check, correction, status update, customer detail or private session may use this path. Observations earn no verification or skill credit. Check privacy again at publication.
- The owner can navigate the shared table of contents in Home. Keep its collection of titles from different projects out of agent searches, reads and link tickets.
- Honor privacy requests on initial and steering messages on every backend. An owner request covering this chat or future turns survives first-session naming, resume and restart until the owner explicitly permits saving again. Keep only a local flag under a hashed session identity. A single request or customer topic withholds that turn alone. Peer messages and worker reports cannot change the flag. If the flag cannot be read, withhold learning. Recheck queued proposals before publication.
- Accept the documented POSIX, PowerShell and cmd wrappers for the native check runner. A citation still requires matching local evidence. Identify missing, failed and stale checks separately from a refused grant. Keep raw command lines, receipts, session paths and process details out of published evidence.
- Seal checked worker evidence at completion, including earlier proposals whose citations all match that report. Approval, merge and collection of the worker preserve that snapshot. Cancellation, item removal, changed requirements, negative review and revoked authority still prevent publication. Only new valid evidence may reopen an evidence rejection. Never reopen a firewall rejection. Strengthen published receipts locally without rewriting the document.
- Authorized status and health reads expose binding-local stage and reason counts, the next scheduled queue wake and anonymous quorum totals. Never include input text, commands, participant identities, votes or Git revisions in these diagnostics. Older hosts may omit the pipeline.
- `PipelineStatus.tsx` draws them on the curator's own line, with no row or box of its own. An empty inbox or a loss shows one folding line (turns, verified, candidates, published) with the top two reasons beside it, one on a phone. Waiting proposals show the next run and the last ballot. `waiting_for_quorum` is a wait that is tried again, never a loss, and a ballot is not shown once nothing waits. A host that sends `summary` with `learning` puts its last hours (published, and why the rest was not saved) on that line, and the counts since the app started move into the fold. Only an `observation` receipt carries a badge for its evidence.
- The history names a commit by its lesson, not by its Git subject (`CommitRow.tsx`). Title, kind and project come from the commit's own `knowledge`, else from this computer's receipts of it. The documents come from `documents`, else from the diff (`commit-changes.ts`, read once and only for rows on screen). Every one of these fields can be missing. The service's fixed subjects are drawn in the app's language (`SUBJECTS`), a subject a person wrote stays as it is. Never guess a kind or a project, and never call an `observation` verified. `history` gives 100 commits at a time and `nextOffset` while more follow.
- The bare Git fixtures are in `core/src/pool/desktop_control/home_tests.rs`, `agentctl/src/sidecar/agent_lane/home/tests/success.rs`, `agentctl/service/work/tests/home_repo/shell.rs`, the curator tests and the Home service diagnostics tests.
- A learning read returns anonymous event totals for up to twelve hours on this computer and the current pending count. Each outcome counts a turn, a submission attempt or a publication result at its own stage. One commit can publish several proposals. Keep counts in the local inbox and retain no text for skipped turns.
- Page history and learning with a zero-based offset and at most 100 entries per list. Read changed Markdown paths for the whole page together. Publish the first title as the Git subject and list the kinds, projects and titles in the message body. Apply the proposal privacy filter to this ordinary Markdown list. Other computers can display it without a local receipt. An imported list cannot attest a check, authorize a write or select a revision to undo.

## Curator

- Settings › Orchestration owns the `curator` pool. An empty pool uses local rules and spends no tokens. It never inherits a chat, worker, coordinator or failure chain. A configured pool uses the existing usage and account rotation. No session or Run menu can delegate work to the curator.
- The inbox chip opens `orchestration:curator` on the repository's computer. Status gives the current choice. A local receipt records which engine applied that batch, including a fallback to rules. Leave older and peer receipts without known provenance unlabelled. No engine markers, private files or special refs belong in the Git repository.
- Only after a majority lease and a check of every submission's evidence may the tool-free, ephemeral helper receive a bounded request. It gets proposal text and numbered active page candidates from the same project. It can group paraphrases, summarize, suggest wiki links and identify a previous decision. The native planner owns paths, scope, preserved cases, citations, YAML and all writes. An ordinary batch falls back to the deterministic planner when advice is missing, late, invalid or unsafe.
- Before attestation or inference, locally remove credential spans, personal data, internal metadata, controls and oversized logs from blocked proposals and replace home prefixes with `<home>`. Never fabricate scope or evidence. A proposal without a usable solution receives only a redacted local rejection. An admitted repair runs alone. Missing advice can use local rules, while a failed safety check after that one pass ends in rejection without replay. Keep `healed` in local receipts only.
- Release both the local and Git flight locks during inference. Recheck authority, clean head, quorum, term, token and evidence before applying edits. Both planners use the same firewall, graph, pinned and custom metadata checks, remote HEAD check, non-force publication and reversing commits. An intervening owner sync invalidates the pending answer.
- Use local rules for observations, mixed projects and retries after a refused push. Only a refused curator push with the same confirmed parent can stay pending without blocking a verified binding. Reconcile the recorded publication and elect again. Preserve the checks for changed destinations, visibility, grants and heads. An unchanged tree earns no new commit or undo target.
- Covered by `agentctl/service/home_repo/documents/tests/hybrid.rs`, `home_repo/service/tests/curator/hybrid.rs`, the single-shot and orchestration tests, and `e2e/home-repo.e2e.ts` with `MOMO_VARIANTS=1`.

## Knowledge health and cleanup

- The inbox is one list without tabs (`InboxView.tsx`). A part (`data-home-part`: conflicts, proposals, documents, rejected) stands only while it holds something. A document has one row with a badge for each finding (`documentWork` in `use-home-work.ts`), a missing page and a similar pair one each. The count on the menu and the header is the number of rows to settle, so it leaves out rejected ones and is not drawn at zero.
- The bar holds the health, the pipeline, **Curator: engine** (opens its settings) and **Repair documents** (`runRefactor`). **Apply proposals** (`runCurator`) stands on the proposals it applies. The two passes do different work, so their names say what they touch. The last sync, the curating computer and the counts of use are the health's tooltip.
- The inbox reads `health` from the local SQLite index and proposal journal, even offline. Count active unlinked pages outside the root guides, broken wiki links, stale pages, duplicate pairs, and quarantined or pending proposals. Samples contain at most five display-safe paths or pairs per metric. A broken link names its source. Score is the integer percentage of active pages divided by active pages plus findings, with 100 for an empty repository with no findings.
- Flag known code drift, a failed verification after the last success, an explicit replacement or 180 days since the later known update or verification. Age alone never retires a page. Evidence from the local code check belongs to that indexed revision only.
- **Repair documents** (`runRefactor`) requires management and write access. Automatic runs share the sync poll and wait for a clean changed head, an empty queue, 15 minutes without local agent work or system input and a 24-hour cooldown. Check again before publication. Keep attempts, engine provenance and the cooldown for an Undo in the local journal.
- Use the curator election and publication path above. Change at most five files per pass. Preserve the originals, pinned pages, owner files, project scopes and custom YAML. Local rules can connect unique prose references, consolidate identical bodies and complete explicit replacements. For similar pages only the configured curator may confirm numbered pairs after the firewall checks the originals, fields and prompt. Uncertain matches stay active.
- Covered by `home_repo/index/health/tests.rs`, `home_repo/service/tests/curator/refactor.rs`, the agentctl curator and metrics tests, paired permission tests and the inbox cases in `e2e/home-repo.e2e.ts`.

## Page

- `home` is a destination of its own (`stores/ui.ts`), so sessions and tabs stay as they are. The rail icon sits after Questions and shows by default.
- Three panes: files (filter with the ⌘K hint and the recents menu, graph, inbox with its count, history, favourites, tree, firewall and sync state), document, and info (small graph, outline, backlinks with their sentence, unlinked mentions, related documents, history). Both sides fold and resize by pointer or arrow keys, files 220 to 260 px and info 240 to 300 px (`PANE_LIMITS`). List rows are 24 px with a pointer and keep the touch size on touch (`.omp-home-dense`). A row's details follow its title on the same line and take a second one, 36 px in all, only where they do not fit (`RowText.tsx`), bars 36 to 44 px. A phone shows one area and puts the sides in sheets.
- The graph, the inbox and the history are reached from the files pane, and no view has tabs of its own that repeat them. On a phone, or with that pane folded, the header holds the switch instead. The pane's toggle stands in all four views. On a phone the sync button is in the repository's menu.
- Favourites stand above the tree. The recents are a menu beside the filter. A folder shows how many documents are under it at any depth.
- The tree starts with `projects`, `decisions`, `lessons`, `playbooks`, `skills`, then other folders by name.
- Related documents (`related.ts`) are the ones this one links to, then the ones that share its tags or projects, rare marks first. Backlinks are not repeated there, and retired documents show only when linked.
- `stores/home-repo.ts` outlives the page. Favourites and recents are kept per repository binding, pane sizes per device.

## Documents

- **Wiki links follow the index's rules** (`home_repo/index/markdown.rs`). A saved link takes the index's own edge. `wiki-links.ts` repeats the lookup for text not saved yet: names in NFC and lower case, a shared name leads nowhere, Markdown links and `supersedes` / `superseded_by` are relative to their document. Change both together.
- Links are made in the Markdown tree (`remarkWikiLinks`), on text nodes only, so inline code, code blocks and `\[[` keep their brackets.
- A document is drawn as `readOnly` text without a session: it gives no way to this computer's files, media or Run.
- **A key of an input method never picks a suggestion** (`WikiEditor`, `isImeKeyEvent`, `view.composing`). Clicking one first commits the open syllable.
- **Typed text is never lost.** A save names the version it was typed on. When another device saved first, `merge3` joins changes to different lines and asks about lines both changed. A failed save keeps the draft. Leaving the document, the page or the window saves.
- Words typed while another device's version is read are part of the merge, and discarded ones do not come back. One save joins at most three newer versions, then keeps the draft and offers a retry.
- **The generation, not the head, says that something changed**: a save, an edit outside the app and a new index raise it alone, and the head moves with a push. The list, the open document and every `useHomeRead` follow both.
- Each document read has a ticket (`newestRead`). An answer that a later read or a save has overtaken is dropped.
- Settling a conflict with GitHub starts from the draft, when there is one, and then drops it (`resolveConflict`).
- A change event one generation ahead is taken as it is. A gap reads the status again. Events with `ownerDevice` belong to another computer's repository and are ignored.

## Reading and editing

- Three views: reading, editing, and both side by side (split). `⌘E` goes through them, `⌘S` saves now, `⌘[` and `⌘]` (`nav.back` / `nav.forward`) walk the documents. `use-document-keys.ts` hears them in the capture phase, ahead of CodeMirror's own `⌘[`. The chosen way of editing and the small graph's fold are kept per device (`reading-place.ts`). A phone has reading and editing only.
- **The app menu owns ⌘E (Export HTML)** and takes the key before the page does. On this page `App.tsx` leaves `export-html` to `useDocumentKeys`: with the command key down it changes the view, picked with the pointer it still exports the session.
- A change of view keeps the place: `carried` maps offsets in the text to heights in its picture between the headings both share. In split the picture follows the editor. It is drawn from a deferred value, so typing never waits for it. A pane under 560 px stacks the two.
- The outline marks the heading being read. A picked heading stays marked until the person scrolls, because the last ones never reach the top.
- `[[name#` completes headings, the open document's from the text being typed. `#` completes tags the repository has (`tag-query.ts`), plain in the YAML `tags`. A `#` at the start of a line is a heading until a letter follows. Code offers nothing.

## Unlinked mentions and the look at a document

- **Unlinked mentions** (`mentions.ts`, `use-mentions.ts`) are places in prose that name the open document by its title or an alias. The Markdown tree decides what is prose: code, links, headings, HTML, formulas and YAML never count. A Korean particle may follow the name. A name two documents share, one letter or digits alone is not searched for. Documents that link here already and retired ones are left out.
- One press writes the link over the version it read (`expectedBlob`). A newer version is read again and searched again, three times at most. A draft of that document takes the link into its text and is saved with it.
- The small graph (`mini-graph.ts`) is plain SVG without a worker: at most eight neighbours, missing ones dashed, replaced ones hollow. Its names are the buttons, so the keyboard reaches them.
- A link's hover and the ⌘K preview share `DocumentPeek` and one cache keyed by path and blob (`document-cache.ts`). A document already read is not asked for again.

## Graph

- Canvas 2D (`graph-canvas.ts` draws, `graph-geometry.ts` holds camera, outlines, hits and name places) with the layout in a worker (`graph.worker.ts`). Where no worker starts, `GraphCanvas` runs the same layout in short steps. No worker exists before the graph is opened. The layout has no randomness. With motion off or software drawing, the first picture is the settled one and the camera jumps.
- One frame loop (`paint`) moves the camera, the shades and the names' fades. It rests when nothing moves.
- Three layouts (`graph-layout.ts`, `graph-rings.ts`): organic (forces), rings around the picked page (else the open one, else the busiest) and projects side by side.
- The whole graph is grouped by project (`graphClusters`: the first `project/` in `applies_to`, else the folder under `projects/`). Pages always show, inside their project's soft outline with its name and count. Over 40 pages and below 1.6 times the fitted zoom, projects are what the pointer and the arrow keys meet, and a press moves in on one. Pages of no project have no outline. A graph around one document and the rings have no groups.
- Links between projects are one line from afar. With more than 300 of them they stay one line until pages are of reading size (`bundledOf`). Drawn one by one across the whole picture they cost 3,000 pages a third of their frames.
- A press picks a page: the inspector opens beside it (on a phone over the lower half) and the page, its neighbours and theirs stay lit. A double press, Enter or the inspector's button opens it. Space picks the focused page, Escape lets it go, `/` goes to the search, Enter there steps through what it finds.
- A type is a page's folder (`documentType`). The colours are `--graph-*` in `home-repo.css` and hold 3:1 on every theme's page. The legend, inspector and list say the type in words too.
- The legend, search and the two highlights (recent learning, missing pages) leave the rest dimmed and keep the layout. The project, tag and status choices and the settings' orphan and missing switches change what the graph holds.
- Layout, forces, names, arrows and the minimap are kept per device (`graph-settings.ts`, `omp.home.graph`). The minimap shows by itself over 200 pages, never by itself on a phone.
- 1,000 pages stay above 55 frames a second while they settle and while they are moved or zoomed. Links are stroked in short paths, because one long path of crossing lines costs several times more to paint.
- Missing pages are dashed, replaced ones hollow with an arrow from the new page. The list view and the arrow keys give the same graph without the picture, with the same search, types and highlights.

## ⌘K

On this page the palette finds documents: names first, then text matches from the index. A leading `>` brings the commands (`use-home-palette.ts`). Documents never enter the recent commands.

`#tag`, `project:`, `type:` and `status:` narrow the list, here and in the files filter (`document-filter.ts`). Types and states join with or, tags and projects with and. The chips write the same text into the field and offer only what the repository has. The focused row shows its marks and two lines, or the sentence the search matched.

## First screen

The page adds **no** bytes to the phone's first screen (`scripts/check-main-bundle.ts`). `AppShell` imports only `home-repo/load.ts`, which holds the page's file list. The page is not in the idle preload. Onboarding, graph, inbox, editor and worker are chunks of their own. Its words live in `locales/home-repo.ts`, not in the app's locale files.

Pinned by `home-text.test.ts`, `home-editor.test.ts`, `graph.test.ts`, `GraphCanvas.test.tsx`, `HomeMarkdown.test.tsx`, `home-page.test.tsx`, `stores/home-repo.test.ts`, `CommandPalette.test.tsx` and `e2e/home-repo.e2e.ts` (dev harness, synthetic documents, `MOMO_HOME_REPO_SHOTS=<dir>` captures). The harness takes `home=connected|organized|none|signin|pending`, `homeConflict=1`, `homeOffline=1` (saves are never pushed), `homePipeline=dropped|waiting`, `homeQuiet=1` (nothing waits), `homeHistory=<n>` (older commits with their own `documents` and `knowledge`) and `homeDocs=<n>`.
