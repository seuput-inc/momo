import { SCRATCH_TERMINAL_TAB } from "../../shared/terminal-types";

/**
 * The tab id that reads a file of this computer whatever tab the window shows: the quick terminal's, which no paired
 * computer holds, so main never sends the read to the active tab's host (`targetFor` in `main/ipc.ts`). A path from
 * this computer's open dialog or from this device's own settings (a sound file, a keymap file, another terminal's
 * config) names a file here; `~/` is this computer's home, and an absolute path is read as it is.
 */
export const THIS_COMPUTER_TAB = SCRATCH_TERMINAL_TAB;
