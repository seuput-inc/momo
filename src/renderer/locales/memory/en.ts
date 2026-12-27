import { en as handoffs } from "./handoffs.en";
import { en as maintenance } from "./maintenance.en";
import { en as overview } from "./overview.en";
import { en as pages } from "./pages.en";
import { en as profile } from "./profile.en";
import { en as search } from "./search.en";
import { en as sessions } from "./sessions.en";
import { en as shell } from "./shell.en";

export const memoryEn: Record<string, string> = {
	...shell,
	...overview,
	...search,
	...pages,
	...handoffs,
	...sessions,
	...profile,
	...maintenance,
};
