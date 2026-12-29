import { createContext } from "react";

// Only a wait line shares the three slots. A streaming reply or agent lane shows progress outside the list.
export type InlineSteps = "thinking" | "tools" | "progress";
export const LivePreviewContext = createContext<InlineSteps | "wait" | null>(null);
