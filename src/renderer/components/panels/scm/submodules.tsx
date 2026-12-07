/**
 * Changed submodule selection keys and status badges for the Changes panel.
 */
import type { RpcGitSubmoduleMark } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { Badge } from "../../common";

const KEY_MARK = "\0submodule\0";

export interface SubmoduleFile {
	submodule: string;
	path: string;
	pointer: boolean;
}

export const submoduleKey = (file: SubmoduleFile): string =>
	`${KEY_MARK}${file.submodule}\0${file.pointer ? "pointer" : "worktree"}\0${file.path}`;

export function parseSubmoduleKey(key: string): SubmoduleFile | null {
	if (!key.startsWith(KEY_MARK)) return null;
	const [submodule, origin, path] = key.slice(KEY_MARK.length).split("\0");
	if (!submodule || !path || (origin !== "pointer" && origin !== "worktree")) return null;
	return { submodule, path, pointer: origin === "pointer" };
}

export function selectionLabel(key: string): string {
	const file = parseSubmoduleKey(key);
	return file ? `${file.submodule}/${file.path}` : key;
}

export const shortSha = (sha: string | null) => (sha ? sha.slice(0, 7) : "∅");
export const pointerMoved = (mark: RpcGitSubmoduleMark): boolean => mark.from !== mark.to;

export function SubmoduleBadges({ mark }: { mark: RpcGitSubmoduleMark }) {
	const t = useT();
	return (
		<span className="flex shrink-0 items-center gap-1" data-submodule-mark>
			{pointerMoved(mark) && (
				<Badge
					data-submodule-pointer
					size="xs"
					title={t("scm.submodule.pointerTitle", { from: mark.from ?? "∅", to: mark.to ?? "∅" })}
					variant="info"
				>
					<span className="font-mono">{`${shortSha(mark.from)}→${shortSha(mark.to)}`}</span>
				</Badge>
			)}
			{(mark.modified || mark.untracked) && (
				<Badge data-submodule-dirty size="xs" variant="warning">
					{t(mark.modified ? "scm.submodule.modified" : "scm.submodule.untracked")}
				</Badge>
			)}
			{!mark.initialized && (
				<Badge data-submodule-uninitialized size="xs" variant="muted">
					{t("scm.submodule.uninitialized")}
				</Badge>
			)}
		</span>
	);
}
