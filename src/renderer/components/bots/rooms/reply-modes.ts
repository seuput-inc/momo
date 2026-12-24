/** Who answers a post that names nobody, as a list to pick from: each member first, everyone, or only @mentions. */
import type { Bot, RoomReplyMode } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";

export function useReplyModes(members: readonly Bot[]): { value: RoomReplyMode; label: string }[] {
	const t = useT();
	const remote = useBotsStore(s => s.state.remote);
	return [
		...members.map(({ id, name, device: host }) => {
			// A paired computer's bot says whose it is, so one named as the group does not read as the group.
			const device = host && remote?.find(entry => entry.device === host)?.name;
			return {
				value: `bot:${id}` as const,
				label: device ? t("bots.groups.replies.botOn", { name, device }) : t("bots.groups.replies.bot", { name }),
			};
		}),
		{ value: "all", label: t("bots.groups.replies.all") },
		{ value: "mentions", label: t("bots.groups.replies.mentions") },
	];
}
