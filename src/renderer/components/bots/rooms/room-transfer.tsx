/** Listen only on the source desktop. The feed is a wake-up, never a source of approval data. */
import { useEffect, useState } from "react";
import type { RoomApproval, RoomTransferRequest } from "../../../../shared/bots";
import { loadChunk } from "../../../lib/chunk-load";
import { onLocalBotFeedSeed } from "../../../stores/bots";
import { webRuntime } from "../../../web/runtime";
import type { TransferApproval } from "./TransferApproval";

export function nativeOwner() {
	const platform = document.documentElement.dataset.platform;
	return !webRuntime() && (platform === "darwin" || platform === "win32");
}
export async function request(input: RoomTransferRequest) {
	if (!nativeOwner()) throw Error();
	return window.omp.bots.command(input);
}

/** An agent can submit a move before any of the user-opened dialogs have loaded. */
export function ApprovalGate() {
	const [review, setReview] = useState<{ plan: RoomApproval; Approval: typeof TransferApproval }>();
	const [busy, setBusy] = useState(false);
	useEffect(() => {
		if (busy || !nativeOwner() || !window.omp?.bots?.command) return;
		let active = true;
		let reading = false;
		let again = false;
		let failures = 0;
		let timer: ReturnType<typeof setTimeout> | undefined;
		async function read() {
			if (!active) return;
			if (reading) {
				again = true;
				return;
			}
			reading = true;
			try {
				const { roomApproval: current } = await request({ action: "roomTransfer", step: "approval" });
				if (!active || again) return;
				clearTimeout(timer);
				if (!current || !Number.isSafeInteger(current.expiresAt) || current.expiresAt <= Date.now()) {
					failures = 0;
					setReview(undefined);
					return;
				}
				const { TransferApproval: Approval } = await loadChunk(() => import("./TransferApproval"));
				if (!active || again) return;
				failures = 0;
				setReview({ plan: current, Approval });
				// Wait for the requesting bot's turn to finish. A blocked move needs a new preview.
				timer =
					current.ready || current.blockers?.length
						? setTimeout(() => setReview(undefined), current.expiresAt - Date.now())
						: setTimeout(read, 1500);
			} catch {
				if (!active) return;
				setReview(undefined);
				clearTimeout(timer);
				// A busy owner lock or failed import must not consume the only wake-up.
				if (!again) timer = setTimeout(read, Math.min(1500 * 2 ** failures++, 30_000));
			} finally {
				reading = false;
				if (again) {
					again = false;
					void read();
				}
			}
		}
		const off = window.omp.bots.onItemsV2Changed?.(({ device }) => {
			if (device === null) void read();
		});
		// A watched local room reports its turn ending independently of the item feed.
		const offRoom = window.omp.bots.onRoomLive?.(({ device, ended }) => {
			if (device === undefined && ended?.length) void read();
		});
		const offSeed = onLocalBotFeedSeed(read);
		window.addEventListener("focus", read);
		void read();
		return () => {
			active = false;
			clearTimeout(timer);
			off?.();
			offRoom?.();
			offSeed();
			window.removeEventListener("focus", read);
		};
	}, [busy]);

	if (!review) return null;
	const { plan, Approval } = review;
	return (
		<Approval
			key={plan.token}
			plan={plan}
			onStart={() => setBusy(true)}
			onFinish={() => {
				setReview(undefined);
				setBusy(false);
			}}
		/>
	);
}
