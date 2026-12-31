import { createContext } from "react";
import type { SessionRuntime } from "../../stores/session-runtime-context";

/** A shared surface can store pictures separately from the author's other files. */
export const ImageRuntime = createContext<SessionRuntime | null>(null);
