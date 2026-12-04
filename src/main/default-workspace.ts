import { core } from "./core/process";
import { momoHome } from "./momo-paths";

/** GUI-owned workspace for Work mode and chat tabs (`~/momo/chats`): a full agent outside any user project. */
export async function defaultWorkspace(create = true): Promise<string> {
	return (await core().call<string>("fs.defaultWorkspace", { home: momoHome(), create })).result;
}
