import { useId } from "react";
import { isOutputStyleId, OUTPUT_STYLE_IDS } from "../../../../resources/gui-bridge/modes/output-style-contracts";
import { useT } from "../../lib/i18n";
import { useOutputStyleStore } from "../../stores/output-style";
import { Select } from "../common";
import { SettingsRow } from "./SettingsLayout";

export function OutputStyleRow() {
	const t = useT();
	const id = useId();
	const style = useOutputStyleStore(state => state.style);
	const loaded = useOutputStyleStore(state => state.loaded);
	return (
		<SettingsRow
			control={
				<Select
					disabled={!loaded}
					id={id}
					onChange={event => {
						const next = event.target.value;
						if (isOutputStyleId(next)) useOutputStyleStore.getState().setStyle(next);
					}}
					options={OUTPUT_STYLE_IDS.map(value => ({ value, label: t(`settings.gui.outputStyle.${value}`) }))}
					value={style}
				/>
			}
			htmlFor={id}
			id="setting-gui-outputStyle"
			label={t("settings.gui.outputStyle")}
		/>
	);
}
