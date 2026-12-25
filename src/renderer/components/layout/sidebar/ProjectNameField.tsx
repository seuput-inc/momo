/** The inline name editor of a project's header, for this computer's list and a paired host's: Enter or blur saves. */
import { useRef, useState } from "react";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { onEscape } from "../../../lib/keymap";
import { Input } from "../../common";

export function ProjectNameField({
	name,
	onSave,
	onClose,
}: {
	name: string;
	onSave: (name: string) => void;
	/** The field goes: `key` when a key closed it, so the header takes the focus back. */
	onClose: (via: "key" | "blur") => void;
}) {
	const t = useT();
	const [draft, setDraft] = useState(name);
	const closed = useRef(false);
	const close = (via: "key" | "blur", save?: string) => {
		if (closed.current) return;
		closed.current = true;
		if (save !== undefined) onSave(save);
		onClose(via);
	};
	return (
		<div className="min-w-0 flex-1 pl-1">
			<Input
				aria-label={t("sidebar.menu.rename")}
				autoFocus
				controlSize="sm"
				onBlur={event => close("blur", event.currentTarget.value)}
				onChange={event => setDraft(event.target.value)}
				onFocus={event => event.currentTarget.select()}
				onKeyDown={event => {
					if (isImeKeyEvent(event)) return;
					if (event.key === "Enter") {
						event.preventDefault();
						close("key", event.currentTarget.value);
					}
					onEscape(event, () => close("key"));
				}}
				value={draft}
			/>
		</div>
	);
}
