/** Help › "What Momo can do" feature sheet. */

import {
	BarChart3,
	Brain,
	CalendarClock,
	Columns2,
	Columns3,
	Globe,
	type LucideIcon,
	Palette,
	PawPrint,
	Smartphone,
	SquareTerminal,
} from "lucide-react";
import { useT } from "../../lib/i18n";
import { type StarterStep, useStarterGuideStore } from "../../stores/starter-guide";
import { useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import { Badge, Button, ListRow, Sheet } from "../common";
import { usePetPrefs } from "../pet/pet-prefs";

interface Capability {
	id: string;
	icon: LucideIcon;
	step?: StarterStep;
	open?: () => void;
	desktopOnly?: true;
}

const ui = () => useUiStore.getState();

export const CAPABILITIES: readonly Capability[] = [
	{ id: "parallel", icon: Columns2, step: "split" },
	{ id: "board", icon: Columns3, open: () => ui().openBoard() },
	{ id: "preview", icon: Globe, open: () => ui().setPanelTab("preview") },
	{ id: "schedules", icon: CalendarClock, open: () => ui().openSettings("schedules") },
	{ id: "memory", icon: Brain, open: () => ui().openSettings("memory") },
	{ id: "phone", icon: Smartphone, open: () => ui().openSettings("connections:mobile-web"), desktopOnly: true },
	{ id: "stats", icon: BarChart3, open: () => ui().openInsights("stats", "all") },
	{ id: "cli", icon: SquareTerminal, open: () => ui().setPanelTab("terminal"), desktopOnly: true },
	{ id: "look", icon: Palette, step: "look", open: () => ui().openThemePicker() },
	{ id: "pet", icon: PawPrint, open: () => ui().openSettings("appearance"), desktopOnly: true },
];

export function CapabilitiesSheet() {
	const t = useT();
	const open = useUiStore(state => state.capabilitiesOpen);
	const close = useUiStore(state => state.closeCapabilities);
	const done = useStarterGuideStore(state => state.done);
	const petOn = usePetPrefs(state => state.enabled);
	const onPhone = webRuntime() !== null;

	return (
		<Sheet kind="capabilities" onClose={close} open={open} size="md" title={t("capabilities.title")}>
			<ul className="flex flex-col gap-0.5" data-capabilities>
				{CAPABILITIES.filter(item => !(onPhone && item.desktopOnly)).map(item => {
					const Icon = item.icon;
					const inUse = (item.step !== undefined && done.includes(item.step)) || (item.id === "pet" && petOn);
					return (
						<li data-capability={item.id} key={item.id}>
							<ListRow
								actions={
									<Button
										onClick={() => {
											close();
											if (item.open) item.open();
											else if (item.step) useStarterGuideStore.getState().startTour(item.step);
										}}
										size="sm"
										variant="secondary"
									>
										{t(item.open ? "capabilities.open" : "capabilities.showMe")}
									</Button>
								}
								actionsAtRest
								description={t(`capabilities.${item.id}.body`)}
								descriptionLines={2}
								leading={<Icon aria-hidden className="size-(--sc-icon-md) text-(--sc-text-muted)" />}
								meta={inUse ? <Badge variant="success">{t("capabilities.inUse")}</Badge> : undefined}
								title={t(`capabilities.${item.id}.title`)}
							/>
						</li>
					);
				})}
			</ul>
		</Sheet>
	);
}
