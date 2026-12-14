import { BookOpen, Boxes, Check, Code2, Database, Globe, Plus, Users } from "lucide-react";
import { useState } from "react";
import presets from "../../../../../native/momo/crates/agentctl/src/agentctl/app/catalog/mcp.json";
import type { RpcMcpServerInfo } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { useTabRpc } from "../../../lib/tab-rpc";
import { toastError } from "../../../stores/toast";
import { Badge, Button, Input, Modal, SectionLabel } from "../../common";

type Preset = (typeof presets)[number];
const icons: Record<string, typeof Boxes> = { dev: Code2, docs: BookOpen, web: Globe, team: Users, data: Database };

export function matchingPresets(query: string, category: string) {
	const needle = query.trim().toLowerCase();
	return presets.filter(
		p =>
			(category === "all" || p.category === category) &&
			[p.title, p.id, p.url, p.command, ...(p.args ?? [])].some(value => value?.toLowerCase().includes(needle)),
	);
}

export function installedPreset(p: Preset, servers: RpcMcpServerInfo[]) {
	return servers.find(
		server =>
			server.offReason?.kind !== "otherTool" &&
			(server.name.toLowerCase() === p.id ||
				(p.url && server.url?.replace(/\/$/, "") === p.url.replace(/\/$/, "")) ||
				(p.args && server.edit?.args?.includes(p.args.at(-1) ?? ""))),
	);
}

export function McpCatalog({
	servers,
	disabled,
	onAdded,
}: {
	servers: RpcMcpServerInfo[];
	disabled: boolean;
	onAdded: (name: string, oauth: boolean) => Promise<void>;
}) {
	const t = useT();
	const rpc = useTabRpc();
	const [query, setQuery] = useState("");
	const [category, setCategory] = useState("all");
	const [form, setForm] = useState<Preset | null>(null);
	const [input, setInput] = useState("");
	const [busy, setBusy] = useState<string | null>(null);
	const visible = matchingPresets(query, category);
	const close = () => {
		setForm(null);
		setInput("");
	};
	const install = async (p: Preset) => {
		if (disabled || busy) return;
		if (p.input && !input.trim()) {
			setForm(p);
			return;
		}
		setBusy(p.id);
		try {
			const res = await rpc.mcpAdd(p.id, { preset: p.id, ...(p.input ? { input: input.trim() } : {}) }, "user");
			if (!res.success) {
				toastError({ title: t("mcp.wizard.addFailed"), error: res });
				return;
			}
			close();
			await onAdded(p.id, Boolean(p.oauth));
		} catch (error) {
			toastError({ title: t("mcp.wizard.addFailed"), error });
		} finally {
			setBusy(null);
		}
	};
	return (
		<section className="@container mt-5 flex min-w-0 flex-col gap-2" data-mcp-catalog>
			<div className="flex flex-wrap items-center justify-between gap-2">
				<SectionLabel count={visible.length}>{t("mcp.hub.catalog")}</SectionLabel>
				<div className="min-w-0 flex-1 max-w-64">
					<Input
						aria-label={t("mcp.hub.search")}
						type="search"
						className="min-h-9"
						placeholder={t("mcp.hub.search")}
						value={query}
						onChange={e => setQuery(e.target.value)}
					/>
				</div>
			</div>
			<div className="flex flex-wrap items-center gap-1">
				{["all", ...Object.keys(icons)].map(key => (
					<Button
						key={key}
						className="min-h-9 min-w-9 px-1.5!"
						aria-pressed={category === key}
						onClick={() => setCategory(key)}
						size="sm"
						variant={category === key ? "secondary" : "ghost"}
					>
						{t(`mcp.hub.${key}`)}
					</Button>
				))}
			</div>
			{!visible.length && (
				<span className="break-all text-sc-sm text-(--sc-text-muted)">{t("extPanel.noMatch", { query })}</span>
			)}
			<div className="grid min-w-0 gap-2 @min-[32rem]:grid-cols-2 @min-[54rem]:grid-cols-3">
				{visible.map(p => {
					const Icon = icons[p.category] ?? Boxes;
					const installed = installedPreset(p, servers);
					return (
						<div
							key={p.id}
							data-mcp-preset={p.id}
							className="flex min-w-0 items-center gap-2 rounded-(--sc-radius-md) border border-(--sc-line) px-3 py-2"
						>
							<Icon aria-hidden className="size-(--sc-icon-lg) shrink-0 text-(--sc-accent)" />
							<div className="min-w-0 flex-1">
								<div className="text-sc-md font-medium break-words">{p.title}</div>
								<div className="text-sc-xs text-(--sc-text-muted)">
									{t(`mcp.hub.${p.category}`)} · {p.command ?? "HTTP"}
									{p.oauth ? " · OAuth" : ""}
								</div>
							</div>
							{installed ? (
								<Badge variant="success">
									<Check aria-hidden />
									{t("mcp.hub.installed")}
								</Badge>
							) : (
								<Button
									size="sm"
									icon={<Plus />}
									className="min-h-9"
									aria-label={`${p.title} ${t("mcp.hub.add")}`}
									disabled={disabled || busy !== null}
									loading={busy === p.id}
									variant="secondary"
									onClick={() => void install(p)}
								>
									{t("mcp.hub.add")}
								</Button>
							)}
						</div>
					);
				})}
			</div>
			{form && (
				<Modal
					open
					panelClassName="[&_button]:min-w-9 [&_button]:min-h-9 [&_input]:min-h-9"
					onClose={busy ? null : close}
					size="sm"
					title={form.title}
				>
					<form
						className="flex flex-col gap-4"
						onSubmit={e => {
							e.preventDefault();
							void install(form);
						}}
					>
						<Input
							autoFocus
							autoComplete="off"
							spellCheck={false}
							label={t(`mcp.hub.${form.input}`)}
							type={form.input === "token" ? "password" : "text"}
							value={input}
							onChange={e => setInput(e.target.value)}
						/>
						<div className="flex justify-end gap-2">
							<Button type="button" className="min-h-9" onClick={close} disabled={!!busy} variant="ghost">
								{t("common.cancel")}
							</Button>
							<Button
								type="submit"
								className="min-h-9"
								disabled={disabled || !input.trim()}
								loading={busy !== null}
							>
								{t("mcp.hub.connect")}
							</Button>
						</div>
					</form>
				</Modal>
			)}
		</section>
	);
}
