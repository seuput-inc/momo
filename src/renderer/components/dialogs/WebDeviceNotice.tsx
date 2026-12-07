/** Desktop-only toast notice when a new Mobile web device connects, with a Block action. */
import { useEffect } from "react";
import { useT } from "../../lib/i18n";
import { toast, toastError } from "../../stores/toast";

const NOTICE_MS = 15_000;

export function WebDeviceNotice() {
	const t = useT();
	useEffect(
		() =>
			window.omp.mobileWeb.devices.onConnected(device => {
				toast({
					variant: "info",
					message: t("mobileWeb.notice.message", { name: device.name }),
					durationMs: NOTICE_MS,
					action: {
						label: t("mobileWeb.notice.block"),
						run: () =>
							void window.omp.mobileWeb.devices
								.revoke(device.id)
								.catch((error: unknown) => toastError({ title: t("mobileWeb.notice.blockFailed"), error })),
					},
				});
			}),
		[t],
	);
	return null;
}
