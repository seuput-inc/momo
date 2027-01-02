/** Listen only on the source desktop. The feed is a wake-up, never a source of approval data. */
import { Suspense, useEffect, useState } from "react";
import type { RoomApproval, RoomTransferRequest } from "../../../../shared/bots";
import { lazyChunk } from "../../../lib/chunk-load";
import { webRuntime } from "../../../web/runtime";

export function nativeOwner() {
	const platform = document.documentElement.dataset.platform;
	return !webRuntime() && (platform === "darwin" || platform === "win32");
}
export async function request(input: RoomTransferRequest) {
	if (!nativeOwner()) throw Error();
	return window.omp.bots.command(input);
}

const Approval = lazyChunk(() => import("./TransferApproval").then(module => ({ default: module.TransferApproval })));

export function ApprovalGate() {
	const [plan, setPlan] = useState<RoomApproval>();
	const [busy, setBusy] = useState(false);
	useEffect(() => {
		if (busy || !nativeOwner() || !window.omp?.bots?.onItemsV2Changed) return;
		let active = true;
		let reading = false;
		let again = false;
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
					setPlan(undefined);
					return;
				}
				setPlan(current);
				// Wait for the requesting bot's turn to finish. A blocked move needs a new preview.
				timer =
					current.ready || current.blockers?.length
						? setTimeout(() => setPlan(undefined), current.expiresAt - Date.now())
						: setTimeout(read, 1500);
			} catch {
				if (active) setPlan(undefined);
			} finally {
				reading = false;
				if (again) {
					again = false;
					void read();
				}
			}
		}
		const off = window.omp.bots.onItemsV2Changed(({ device }) => {
			if (device === null) void read();
		});
		window.addEventListener("focus", read);
		void read();
		return () => {
			active = false;
			clearTimeout(timer);
			off();
			window.removeEventListener("focus", read);
		};
	}, [busy]);

	return plan ? (
		<Suspense fallback={null}>
			<Approval
				key={plan.token}
				plan={plan}
				onStart={() => setBusy(true)}
				onFinish={() => {
					setPlan(undefined);
					setBusy(false);
				}}
			/>
		</Suspense>
	) : null;
}
