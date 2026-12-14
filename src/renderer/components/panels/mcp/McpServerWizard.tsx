/**
 * Add-server wizard for MCP servers (C1): single-form dialog with transport cards
 * (stdio/http/sse), per-transport fields, name/scope, and an optional test-connection
 * pre-check. `McpServerWizardForm` is portal-free so tests can SSR-render it.
 */

import { Globe, Radio, Terminal } from "lucide-react";
import { type ReactNode, useId, useState } from "react";
import type { RpcMcpServerInfo, RpcMcpServerInput } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { useSessionStore } from "../../../stores/session";
import { toast } from "../../../stores/toast";
import { Button, ChoiceCards, FieldLabel, InlineNotice, Input, Modal } from "../../common";
import { ArrayChipEditor } from "../../settings/editors/ArrayChipEditor";
import { RecordKvEditor } from "../../settings/editors/RecordKvEditor";
import { causeMessage } from "../panel-hooks";
import { McpTestResultView, type McpTestView, summarizeMcpTestData } from "./McpFeedback";

export type McpTransport = RpcMcpServerInput["transport"];
export type McpScope = "user" | "project";

export interface McpWizardValues {
	name: string;
	transport: McpTransport;
	command: string;
	args: string[];
	env: Record<string, unknown>;
	url: string;
	headers: Record<string, unknown>;
	scope: McpScope;
}

export function initialMcpWizardValues(): McpWizardValues {
	return { name: "", transport: "stdio", command: "", args: [], env: {}, url: "", headers: {}, scope: "project" };
}

/** Server-name alphabet — matches the agent's validateServerName regex. */
export const MCP_SERVER_NAME_PATTERN = /^[a-zA-Z0-9_.:-]+$/;
export const MCP_SERVER_NAME_MAX = 100;

export type McpNameError = "empty" | "tooLong" | "invalidChars";

export function validateMcpServerName(name: string): McpNameError | undefined {
	if (!name) return "empty";
	if (name.length > MCP_SERVER_NAME_MAX) return "tooLong";
	return MCP_SERVER_NAME_PATTERN.test(name) ? undefined : "invalidChars";
}

export interface McpWizardErrors {
	name?: McpNameError;
	command?: "required";
	url?: "required" | "invalid";
}

export function isValidMcpUrl(value: string): boolean {
	try {
		const { protocol } = new URL(value);
		return protocol === "http:" || protocol === "https:";
	} catch {
		return false;
	}
}

export function validateMcpWizardConfig(values: McpWizardValues): Pick<McpWizardErrors, "command" | "url"> {
	if (values.transport === "stdio") return values.command.trim() ? {} : { command: "required" };
	const url = values.url.trim();
	return !url ? { url: "required" } : isValidMcpUrl(url) ? {} : { url: "invalid" };
}

export function validateMcpWizardForm(values: McpWizardValues): McpWizardErrors {
	const nameError = validateMcpServerName(values.name.trim());
	return { ...validateMcpWizardConfig(values), ...(nameError ? { name: nameError } : {}) };
}

function stringifyRecord(record: Record<string, unknown>): Record<string, string> {
	const out: Record<string, string> = {};
	for (const [rawKey, rawValue] of Object.entries(record)) {
		const key = rawKey.trim();
		const value = typeof rawValue === "string" ? rawValue : String(rawValue);
		if (key && value) out[key] = value;
	}
	return out;
}

export function buildMcpServerInput(values: McpWizardValues): RpcMcpServerInput {
	if (values.transport === "stdio") {
		const env = stringifyRecord(values.env);
		return {
			transport: "stdio",
			command: values.command.trim(),
			...(values.args.length > 0 ? { args: values.args } : {}),
			...(Object.keys(env).length > 0 ? { env } : {}),
		};
	}
	const headers = stringifyRecord(values.headers);
	return {
		transport: values.transport,
		url: values.url.trim(),
		...(Object.keys(headers).length > 0 ? { headers } : {}),
	};
}

export interface McpServerWizardProps {
	open: boolean;
	onClose: () => void;
	onAdded: (name: string) => void;
	editing?: RpcMcpServerInfo;
}

const TRANSPORTS: Array<{ id: McpTransport; icon: ReactNode }> = [
	{ id: "stdio", icon: <Terminal className="size-(--sc-icon-sm)" /> },
	{ id: "http", icon: <Globe className="size-(--sc-icon-sm)" /> },
	{ id: "sse", icon: <Radio className="size-(--sc-icon-sm)" /> },
];

const SCOPES: Array<{ id: McpScope; labelKey: string; hintKey: string }> = [
	{ id: "user", labelKey: "mcp.wizard.scope.user", hintKey: "mcp.wizard.scope.userHint" },
	{ id: "project", labelKey: "mcp.wizard.scope.project", hintKey: "mcp.wizard.scope.projectHint" },
];

const NAME_ERROR_KEY: Record<McpNameError, string> = {
	empty: "mcp.wizard.nameRequired",
	tooLong: "mcp.wizard.nameTooLong",
	invalidChars: "mcp.wizard.nameInvalid",
};

export function McpServerWizard({ open, onClose, onAdded, editing }: McpServerWizardProps) {
	const t = useT();
	return (
		<Modal
			bodyClassName="p-0"
			panelClassName="[&_button]:min-w-9 [&_button]:min-h-9 [&_input]:min-h-9"
			onClose={onClose}
			open={open}
			size="md"
			title={t(editing ? "mcp.hub.edit" : "mcp.wizard.title")}
		>
			<McpServerWizardForm
				key={editing?.name ?? "new"}
				editing={editing}
				initialValues={
					editing
						? {
								...editing.edit,
								args: editing.edit?.args ?? [],
								command: editing.edit?.command ?? "",
								url: editing.edit?.url ?? "",
								name: editing.name,
								scope: editing.scope ?? "user",
								transport: editing.transport === "unknown" ? "stdio" : editing.transport,
							}
						: undefined
				}
				onAdded={onAdded}
				onCancel={onClose}
			/>
		</Modal>
	);
}

export interface McpServerWizardFormProps {
	onCancel: () => void;
	onAdded: (name: string) => void;
	editing?: RpcMcpServerInfo;
	initialValues?: Partial<McpWizardValues>;
}

export function McpServerWizardForm({ onCancel, onAdded, initialValues, editing }: McpServerWizardFormProps) {
	const tabRpc = useTabRpc();
	const t = useT();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [values, setValues] = useState<McpWizardValues>(() => ({ ...initialMcpWizardValues(), ...initialValues }));
	const [errors, setErrors] = useState<McpWizardErrors>({});
	const [submitError, setSubmitError] = useState<string | null>(null);
	const [submitting, setSubmitting] = useState(false);
	const [testing, setTesting] = useState(false);
	const [testView, setTestView] = useState<McpTestView | null>(null);
	const busy = submitting || testing;
	const transportLabel = useId();
	const scopeLabel = useId();

	const patch = (next: Partial<McpWizardValues>): void => {
		setValues(prev => ({ ...prev, ...next }));
		setErrors({});
		setSubmitError(null);
		setTestView(null);
	};

	const runAction = async (
		validate: (v: McpWizardValues) => McpWizardErrors,
		setFlag: (on: boolean) => void,
		work: () => Promise<void>,
		onError: (msg: string) => void,
	): Promise<void> => {
		if (!sidecarReady) return;
		const nextErrors = validate(values);
		setErrors(nextErrors);
		if (Object.keys(nextErrors).length > 0) return;
		setSubmitError(null);
		setTestView(null);
		setFlag(true);
		try {
			await work();
		} catch (cause) {
			onError(causeMessage(cause));
		} finally {
			setFlag(false);
		}
	};

	const handleTest = () =>
		runAction(
			validateMcpWizardConfig,
			setTesting,
			async () => {
				const res = await tabRpc.mcpTest({ config: buildMcpServerInput(values) });
				setTestView(res.success ? summarizeMcpTestData(res.data) : { kind: "error", error: res.error });
			},
			error => setTestView({ kind: "error", error }),
		);

	const handleSubmit = () =>
		runAction(
			validateMcpWizardForm,
			setSubmitting,
			async () => {
				const name = values.name.trim();
				const res = await tabRpc.mcpAdd(
					name,
					{ ...buildMcpServerInput(values), ...(editing ? { edit: true } : {}) },
					values.scope,
				);
				if (!res.success) {
					setSubmitError(res.error);
					return;
				}
				toast({ variant: "success", message: t(editing ? "mcp.hub.saved" : "mcp.wizard.added", { name }) });
				onAdded(name);
			},
			setSubmitError,
		);

	const notConnectedReason = !sidecarReady ? t("common.notConnected") : undefined;

	return (
		<div className="flex max-h-[76dvh] flex-col">
			{!sidecarReady && (
				<p className="px-4 pt-3 text-omp-sm text-(--sc-warning)" role="status">
					{t("common.notConnected")}
				</p>
			)}
			<div className="flex flex-1 flex-col gap-3 overflow-y-auto p-4">
				<Input
					autoFocus
					disabled={busy || !!editing}
					error={errors.name ? t(NAME_ERROR_KEY[errors.name]) : undefined}
					label={t("mcp.wizard.name")}
					mono
					onChange={event => patch({ name: event.target.value })}
					placeholder={t("mcp.wizard.namePlaceholder")}
					value={values.name}
				/>
				<div>
					<FieldLabel as="span" id={transportLabel}>
						{t("mcp.wizard.transport")}
					</FieldLabel>
					<ChoiceCards
						aria-labelledby={transportLabel}
						className="grid-cols-3"
						disabled={busy}
						onChange={transport => patch({ transport })}
						optionAttr="data-mcp-transport"
						options={TRANSPORTS.map(tr => ({
							value: tr.id,
							icon: tr.icon,
							title: (
								<span className="font-mono">{tr.id === "http" ? "HTTP" : tr.id === "sse" ? "SSE" : tr.id}</span>
							),
						}))}
						value={values.transport}
					/>
				</div>
				{values.transport === "stdio" ? (
					<>
						<Input
							disabled={busy}
							error={errors.command ? t("mcp.wizard.commandRequired") : undefined}
							label={t("mcp.wizard.command")}
							mono
							onChange={event => patch({ command: event.target.value })}
							placeholder={t("mcp.wizard.commandPlaceholder")}
							value={values.command}
						/>
						<div>
							<FieldLabel as="span">{t("mcp.wizard.args")}</FieldLabel>
							<ArrayChipEditor
								disabled={busy}
								onCommit={args => patch({ args })}
								placeholder={t("mcp.wizard.argsPlaceholder")}
								values={values.args}
							/>
						</div>
						<div>
							<FieldLabel as="span">{t("mcp.wizard.env")}</FieldLabel>
							<RecordKvEditor maskValues disabled={busy} onCommit={env => patch({ env })} value={values.env} />
						</div>
					</>
				) : (
					<>
						<Input
							disabled={busy}
							error={
								errors.url
									? t(errors.url === "required" ? "mcp.wizard.urlRequired" : "mcp.wizard.urlInvalid")
									: undefined
							}
							label={t("mcp.wizard.url")}
							mono
							onChange={event => patch({ url: event.target.value })}
							placeholder={t("mcp.wizard.urlPlaceholder")}
							value={values.url}
						/>
						<div>
							<FieldLabel as="span">{t("mcp.wizard.headers")}</FieldLabel>
							<RecordKvEditor
								disabled={busy}
								maskValues
								onCommit={headers => patch({ headers })}
								value={values.headers}
							/>
						</div>
					</>
				)}
				<div>
					<FieldLabel as="span" id={scopeLabel}>
						{t("mcp.wizard.scope")}
					</FieldLabel>
					<ChoiceCards
						aria-labelledby={scopeLabel}
						className="grid-cols-2"
						disabled={busy || !!editing}
						onChange={scope => patch({ scope })}
						optionAttr="data-mcp-scope"
						options={SCOPES.map(s => ({ value: s.id, title: t(s.labelKey), hint: t(s.hintKey) }))}
						value={values.scope}
					/>
				</div>
				{(testing || testView) && <McpTestResultView testing={testing} view={testView} />}
				{submitError && (
					<InlineNotice
						copyLabel={t("mcp.card.copy")}
						detail={submitError}
						live
						title={t("mcp.wizard.addFailed")}
						tone="danger"
					/>
				)}
			</div>
			<div className="flex shrink-0 flex-wrap items-center gap-2 border-t border-(--sc-line) px-4 py-3">
				<Button
					disabled={!sidecarReady || submitting || !!editing}
					disabledReason={editing ? t("mcp.hub.saveTest") : notConnectedReason}
					loading={testing}
					onClick={() => void handleTest()}
					size="sm"
					variant="secondary"
				>
					{t("mcp.wizard.test")}
				</Button>
				<span className="flex-1" />
				<Button disabled={busy} onClick={onCancel} size="sm" variant="ghost">
					{t("common.cancel")}
				</Button>
				<Button
					disabled={!sidecarReady || testing}
					disabledReason={notConnectedReason}
					loading={submitting}
					onClick={() => void handleSubmit()}
					size="sm"
					variant="primary"
				>
					{t(editing ? "mcp.hub.save" : "mcp.wizard.submit")}
				</Button>
			</div>
		</div>
	);
}
