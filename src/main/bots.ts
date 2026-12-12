/**
 * The core owns the registry. Legacy readers receive `botsChanged`; item feeds negotiate their own pushes.
 */

import type { z } from "zod";
import type { BotContext } from "../../resources/gui-bridge/modes/bots-contracts";
import type { Bot, BotsState, ItemChangeRequest, ItemChangeResult, SharedBots, SharedBotsDelta } from "../shared/bots";
import type { ItemsV2Reply, ItemsV2Request } from "../shared/items-v2";
import type { BotsRoomPost, SharedBotsSchema } from "./remote/app-protocol";
import type { PeerItemCheck, PeerItemStep, PeerItemVerdict } from "./remote/item-work";

/** What this computer heard of a paired host's bots: a copy or a change of it, its link up or down, or that it is gone. */
export interface HostBotsUpdate {
	device: string;
	name?: string;
	online?: boolean;
	/** As the link carried it (`app-protocol.ts`); the core checks every row. */
	change?: z.infer<typeof SharedBotsSchema> | SharedBotsDelta;
	feed?: ItemsV2Reply<{ protocol: 2; action: "itemsFeed" }>;
	forget?: true;
}

/** A paired host's bot posted in one of this computer's groups (`host.bots.roomPost`), from host `device`. */
export type HostBotsRoomPost = BotsRoomPost & { device: string };

export type PeerBotHome = { device: string; cwd: string; sessionId: string; sessionPath: string };
export type PeerBotIntent = { context: BotContext; mail: { id: string; text: string; content: string } | null };

/**
 * Bots across paired computers (the core's `bots_share.rs`): this computer's bots for its paired devices, and what it
 * hears of theirs. Set once the control tools exist.
 */
export interface HostBots {
	controlPort?: number;
	peerItemReceipt(peer: string, tab: string, step: PeerItemStep): Promise<unknown>;
	ownerGrantsPeerItem(device: string, tab: string, check: PeerItemCheck): Promise<PeerItemVerdict>;
	/** The execution host reads part of a file of `peer`'s managed worker inside its worktree (`host.item.artifact`). */
	pairedArtifactExport?(peer: string, tab: string, path: string, offset: number, length: number): Promise<unknown>;
	/** A paired device reads an artifact this computer shared with it (`host.artifacts.read`). */
	pairedArtifactRead?(device: string, id: string): Promise<unknown>;
	/** A device's agent asks one of this computer's bots by name (`host.bots.home`): refused unless it may reach it. */
	home(name: string, deviceId: string, deviceName: string, fromBot?: boolean): Promise<{ path: string; name: string }>;
	/** This computer's bots and items as its paired devices get them (`host.bots.list`). */
	share(): Promise<SharedBots>;
	itemsV2?(request: ItemsV2Request): Promise<unknown>;
	itemsChange?(request: ItemChangeRequest): Promise<ItemChangeResult>;
	cached?(device: string, legacy?: boolean): Promise<{ feed?: unknown; legacy?: unknown } | null>;
	/** A device's change to one of this computer's bots (`host.bots.command`): the copy after it, or a file. */
	from(request: unknown, deviceId: string, deviceName: string, createKey?: string): Promise<unknown>;
	/** Whether the host durably recorded this exact create. An unknown outcome is not a refund. */
	created(device: string, createKey: string): Promise<boolean>;
	candidate(home: PeerBotHome): Promise<boolean>;
	observe(home: PeerBotHome): Promise<PeerBotIntent | null>;
	receipt(mail: PeerBotHome & { id: string; journaled: true }): Promise<boolean>;
	limited(mail: PeerBotHome & { id: string }): Promise<boolean>;
	/** What this computer heard of a paired host's bots; `applied` false: read its whole copy again. */
	remote(update: HostBotsUpdate): Promise<{ applied: boolean }>;
	/** A paired host's bot posted in one of this computer's groups. */
	roomPost(post: HostBotsRoomPost): Promise<unknown>;
}

const quietFolders = new Map<string, Pick<Bot, "folder" | "quiet">>();
const listeners = new Set<(state: BotsState) => void>();

/** Forward a legacy body without retaining its item histories in main. */
export function setBotsState(state: BotsState): void {
	for (const listener of listeners) listener(state);
}

export function onBotsState(listener: (state: BotsState) => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

export function setBotQuietFolders(folders: readonly Pick<Bot, "folder" | "quiet">[]): void {
	quietFolders.clear();
	for (const entry of folders) quietFolders.set(entry.folder, entry);
}

/** The bot whose chats run in `cwd` (a tab in a bot's folder is one of its chats). */
export function botOfFolder(cwd: string | undefined): Pick<Bot, "folder" | "quiet"> | undefined {
	return cwd ? quietFolders.get(cwd) : undefined;
}
