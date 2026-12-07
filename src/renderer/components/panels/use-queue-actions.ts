/**
 * Optimistic queue mutations (`queue_move` to steering, `queue_remove`, `queue_clear`),
 * rolling back on failure and resyncing from `get_queue`.
 */

import { useCallback } from "react";
import { useStore } from "zustand";
import type { StoreApi } from "zustand/vanilla";
import { useT } from "../../lib/i18n";
import { optimisticWrite } from "../../lib/optimistic";
import { useTabRpc } from "../../lib/tab-rpc";
import { type ComposerStore, useComposerStore } from "../../stores/composer";
import { type QueueLane, type QueueStore, useQueueStore } from "../../stores/queue";
import { type SessionStore, useSessionStore } from "../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../stores/session-runtime-context";
import { toastError } from "../../stores/toast";

function writeQueue(
	queueStore: StoreApi<QueueStore>,
	mutate: (state: QueueStore) => Partial<QueueStore>,
	persist: () => Promise<{ success: boolean; error?: string }>,
	failureTitle: string,
	onFailExtra?: () => void,
): Promise<void> {
	return optimisticWrite({
		store: queueStore,
		mutate,
		persist,
		onFailure: failure => {
			onFailExtra?.();
			toastError({ title: failureTitle, error: failure });
		},
		resync: () => queueStore.getState().refresh(),
	});
}

export interface QueueActions {
	ready: boolean;
	canSteer: boolean;
	remove: (lane: QueueLane, id: string) => void;
	steerNow: (id: string) => void;
	clearLane: (lane: QueueLane) => void;
}

export function useQueueActions(): QueueActions {
	const tabRpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const queueStore = sessionRuntimeStore<QueueStore>(tabId, "queue") ?? useQueueStore;
	const t = useT();
	const ready =
		useStore(sessionRuntimeStore<SessionStore>(tabId, "session") ?? useSessionStore, s => s.status) === "ready";
	const stopping = useStore(
		sessionRuntimeStore<ComposerStore>(tabId, "composer") ?? useComposerStore,
		s => s.stopping,
	);
	const canSteer = ready && !stopping;

	const remove = useCallback(
		(lane: QueueLane, id: string) => {
			if (!ready) return;
			void writeQueue(
				queueStore,
				state => ({ [lane]: state[lane].filter(item => item.id !== id) }),
				() => tabRpc.queueRemove(id),
				t("queuePanel.removeFailed"),
			);
		},
		[ready, t, tabRpc, queueStore],
	);

	const steerNow = useCallback(
		(id: string) => {
			if (!canSteer) return;
			void writeQueue(
				queueStore,
				state => {
					const item = state.followUp.find(entry => entry.id === id);
					return item
						? { steering: [...state.steering, item], followUp: state.followUp.filter(entry => entry.id !== id) }
						: {};
				},
				() => tabRpc.queueMove(id, Number.MAX_SAFE_INTEGER, "steering"),
				t("queuePanel.moveFailed"),
				() => queueStore.setState({ moved: null }),
			);
			const items = queueStore.getState().steering;
			const index = items.findIndex(entry => entry.id === id);
			if (index !== -1)
				queueStore
					.getState()
					.noteMoved({ id, lane: "steering", position: index + 1, count: items.length, kind: "lane" });
		},
		[canSteer, t, tabRpc, queueStore],
	);

	const clearLane = useCallback(
		(lane: QueueLane) => {
			if (!ready) return;
			void writeQueue(
				queueStore,
				() => ({ [lane]: [] }),
				() => tabRpc.queueClear(lane),
				t("queuePanel.clearFailed"),
			);
		},
		[ready, t, tabRpc, queueStore],
	);

	return { ready, canSteer, remove, steerNow, clearLane };
}
