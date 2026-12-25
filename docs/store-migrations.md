# Migrating a host store

**Items at v0.18.30.** The [items journal](../native/momo/crates/agentctl/src/agentctl/journal/items.rs) in `momo-agentctl` owns the database, writer lock and recovery on the computer hosting each bot. One owner request can affect several items and owe a notice to each of several chats. A single SQLite transaction keeps those changes, request results and delivery intents consistent.

## Opening and upgrading

The [open path and recovery tests](../native/momo/crates/agentctl/src/agentctl/journal/items/open.rs) distinguish three cases.

1. **First use.** With neither `items.sqlite3` nor `items.sqlite3.committed` present, initialize a temporary database in the same directory. If `items.json` exists, read the whole file, validate the items, board numbers and event references, and import the retained history and legacy request identities. Missing event IDs are assigned during import. Unreadable input, invalid rows or duplicate IDs fail the import. Never invent history pruned by a previous version.
2. **First successful import.** Create the schema and import rows in one transaction. Close the temporary database and publish it without overwriting another file. Verify the database before creating a new commitment marker. The original JSON content stays in place and becomes read-only.
3. **Reopen.** An existing marker locks out competing writers during recovery. A missing database beside the marker is an error. Check the application ID, supported version, full WAL checkpoint, file length against the recovered page count, schema definitions, integrity and foreign keys. A pinned reader can delay recovery. Upgrade a verified older schema in a transaction before loading the item cache.

The database schema and the client protocol have independent version numbers.

| Database schema | Change |
| --- | --- |
| [v1](../native/momo/crates/agentctl/src/agentctl/journal/items_v1.sql) | Item rows, ordered events, legacy request index, owner request outcomes, per-bot number counters and pending chat notices |
| [v2](../native/momo/crates/agentctl/src/agentctl/journal/items_v2.sql) | Session and question-wakeup indexes for pending mail |
| [v3](../native/momo/crates/agentctl/src/agentctl/journal/items_v3.sql) | [Bot memory change history](../native/momo/crates/agentctl/src/agentctl/journal/items/memory.rs) with authorship, provenance and masked line changes. The database stores no file snapshots. |
| [v4](../native/momo/crates/agentctl/src/agentctl/journal/items_v4.sql) | [Ended questions](../native/momo/crates/agentctl/src/agentctl/journal/items/questions.rs) of the question inbox and the random store ID their keys start with. Questions that ended before the upgrade are not added. |

## Durability and recovery

Only the verified database at its final name switches to `journal_mode=WAL`. The writer uses `synchronous=FULL`, `fullfsync=OFF` and foreign keys. Automatic checkpoints start at 256 pages. The 1 MiB journal size limit applies on reuse. A reader holding an older snapshot can temporarily keep a larger log.

**Preserve the entire store before recovery.** Stop writers and retain the original JSON, database, commitment marker and any SQLite side files together. Committed pages can still be in the WAL. A missing, zero-filled, truncated, incompatible or corrupt committed database must fail to open. The original JSON lacks later writes. Never silently reimport it, replace the database with an empty store or attempt an in-place downgrade. Restore a known good backup as a unit.

[Owner writes](../native/momo/crates/agentctl/src/agentctl/journal/items/storage.rs) update the in-memory view after commit. A failed transaction leaves the previous rows and outbox intact. A retry of the same request reads its recorded outcome. [Chat delivery](../native/momo/crates/agentctl/src/agentctl/service/work/bots.rs) retries the same mail ID and removes the intent only after the receiver confirms journaling. An older receiver that cannot confirm leaves the mail pending.

[Messages addressed to an assigned worker](../native/momo/crates/agentctl/src/agentctl/service/messages/item_mail.rs) have a separate receipt tied to the assignment generation. Pending delivery can end in delivery, a holder change, access revocation, an unsupported receiver or expiry.

## Readers and paired computers

The legacy v1 projection includes closed items for seven days and up to 50 recent events per item. Closing an item preserves its stored history. A [legacy subscription](../native/momo/crates/agentctl/src/routines/item_feeds.rs) requests full state separately from the protocol 2 feed.

[Protocol 2](../src/shared/items-v2.ts) names the source device explicitly. Local and paired feeds have their own cursors. The [host service](../native/momo/crates/agentctl/src/agentctl/service/work/items_feed.rs) validates requests and the [journal indexes](../native/momo/crates/agentctl/src/agentctl/journal/items/queries.rs) answer the following reads.

| Read | Result |
| --- | --- |
| `itemsFeed` | A seed of open summaries when the cursor is missing or obsolete. A usable base returns changed rows, removed IDs and absolute counts for affected bots. |
| `itemsPage` | One bot's archived items, up to 50 in descending activity-time and item-number order, with optional unread filtering. |
| `itemDetail` | Up to 50 events in append order. Use one event cursor, either before or after, scoped to the item. |
| `itemsLinked` | Session links that can include archived items. |
| `itemReceipt` | Outcome scoped to the bot, item, request and optional question. An unknown result leaves the write unconfirmed. |
| `questionHistory` | This host's ended questions, up to 50 newest first, without those of hidden sessions when a paired computer asks. An older host refuses the read. |
| `itemsLive`, `botHome` | Fresh activity or a bot's home snapshot from its host. |

The [paired mirror](../native/momo/crates/core/src/hub/desktop/bots/mirror.rs) follows protocol 2 and requests legacy lists separately when needed. Older projections carry only retained history. A disconnected host cannot accept an item change. A malformed response or missing acknowledgement cannot establish a successful write or an empty archive.

The [paired cache](../native/momo/crates/agentctl/src/agentctl/service/work/bots_share.rs) keeps a seed and up to 4 MiB of patches for crash recovery. An incomplete or oversized patch log requires a fresh copy from the host. The [renderer's launch cache](../src/renderer/stores/item-feed.ts) can paint earlier rows but clears its version before requesting a feed. [Page queries](../src/renderer/stores/item-query.ts) always fetch receipts, live activity and bot home from the host.

Regression coverage includes [migration, invalid input and request replay](../native/momo/crates/agentctl/src/agentctl/journal/items/tests.rs), [feed and receipt behavior](../native/momo/crates/agentctl/src/agentctl/service/work/tests/items_feed.rs) and [client protocol tests](../src/shared/items-v2.test.ts).
