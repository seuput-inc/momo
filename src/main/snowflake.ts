/**
 * Tab ids: stock pi-utils' snowflake, minted before omp starts. The rule and its process-wide sequence are the core's
 * (`momo_base::snowflake`, the hub's `snowflake` kind), which also mints the ids of the tabs a layout restore opens.
 */
import { hub, sharedInstance } from "./core/hub";

const snowflakes = sharedInstance("snowflake");

/** The next 16-character hex id; `timestamp` (ms) replaces the clock, for the stock parity check. */
export function nextSnowflake(timestamp?: number): string {
	return hub().callOnce<string>(snowflakes, "next", timestamp === undefined ? {} : { at: timestamp });
}
