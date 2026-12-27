import { ko as handoffs } from "./handoffs.ko";
import { ko as maintenance } from "./maintenance.ko";
import { ko as overview } from "./overview.ko";
import { ko as pages } from "./pages.ko";
import { ko as profile } from "./profile.ko";
import { ko as search } from "./search.ko";
import { ko as sessions } from "./sessions.ko";
import { ko as shell } from "./shell.ko";

export const memoryKo: Record<string, string> = {
	...shell,
	...overview,
	...search,
	...pages,
	...handoffs,
	...sessions,
	...profile,
	...maintenance,
};
