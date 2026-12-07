/**
 * HTTP basic/digest auth prompt for the Preview's page. Credentials go to the single
 * challenge (`authAnswer`) and are never persisted.
 */
import { useEffect, useState } from "react";
import type { PreviewAuthPrompt } from "../../../shared/preview";
import { useT } from "../../lib/i18n";
import { Button, Input, Modal } from "../common";

export function PreviewAuthDialog({
	auth,
	onAnswer,
}: {
	auth: PreviewAuthPrompt | null;
	onAnswer: (id: number, answer: { username: string; password: string } | null) => void;
}) {
	const t = useT();
	const [username, setUsername] = useState("");
	const [password, setPassword] = useState("");
	const id = auth?.id;
	// biome-ignore lint/correctness/useExhaustiveDependencies: cleared per prompt
	useEffect(() => {
		setUsername("");
		setPassword("");
	}, [id]);
	const answer = (value: { username: string; password: string } | null) => {
		if (id !== undefined) onAnswer(id, value);
		setPassword("");
	};
	return (
		<Modal
			footer={
				<>
					<Button onClick={() => answer(null)} size="sm" variant="secondary">
						{t("common.cancel")}
					</Button>
					<Button form="preview-auth" size="sm" type="submit" variant="primary">
						{t("panel.preview.auth.signIn")}
					</Button>
				</>
			}
			onClose={() => answer(null)}
			open={auth !== null}
			size="sm"
			title={t("panel.preview.auth.title")}
		>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">
				{auth &&
					(auth.realm
						? t("panel.preview.auth.bodyRealm", { origin: auth.origin, realm: auth.realm })
						: t("panel.preview.auth.body", { origin: auth.origin }))}
			</div>
			<form
				className="flex flex-col gap-2"
				data-preview-auth
				id="preview-auth"
				onSubmit={event => {
					event.preventDefault();
					answer({ username, password });
				}}
			>
				<Input
					autoComplete="off"
					label={t("panel.preview.auth.username")}
					onChange={event => setUsername(event.target.value)}
					value={username}
				/>
				<Input
					autoComplete="off"
					label={t("panel.preview.auth.password")}
					onChange={event => setPassword(event.target.value)}
					type="password"
					value={password}
				/>
				<p className="text-sc-xs text-(--sc-text-muted)">{t("panel.preview.auth.notKept")}</p>
			</form>
		</Modal>
	);
}
