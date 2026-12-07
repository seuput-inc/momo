import { isOutputStyleId, OUTPUT_STYLE_IDS } from "../../../../resources/gui-bridge/modes/output-style-contracts";
import { useT } from "../../lib/i18n";
import { useOutputStyleStore } from "../../stores/output-style";
import { SettingsSelectRow } from "./SettingsLayout";

export function OutputStyleRow() {
	const t = useT();
	const style = useOutputStyleStore(state => state.style);
	const loaded = useOutputStyleStore(state => state.loaded);
	return (
		<SettingsSelectRow
			disabled={!loaded}
			id="setting-gui-outputStyle"
			label={t("settings.gui.outputStyle")}
			onValueChange={next => {
				if (isOutputStyleId(next)) useOutputStyleStore.getState().setStyle(next);
			}}
			options={OUTPUT_STYLE_IDS.map(value => ({ value, label: t(`settings.gui.outputStyle.${value}`) }))}
			value={style}
		/>
	);
}
