import * as os from "node:os";
import { core } from "./core/process";

/** GUI-owned workspace for Work mode and chat tabs (`~/momo/chats`): a full agent outside any user project. */
export async function defaultWorkspace(create = true): Promise<string> {
	return (await core().call<string>("fs.defaultWorkspace", { home: os.homedir(), create })).result;
}
