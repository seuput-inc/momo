/**
 * Every main-process string (dialogs, notifications, coded failures) in both UI languages, typed. The words live in
 * the shell's catalog, `native_labels.json` (crates/tauri-shell/src/labels.rs), beside the app menu's and the tray's:
 * one file both sides read. Pure data, apart from `i18n.ts` (which needs electron), so tests can hold it against the
 * renderer's names for the same things.
 */
import NATIVE_LABELS from "../../native/momo/crates/tauri-shell/src/native_labels.json";
import type { UiLanguage } from "../shared/ui-language";

export const MAIN_TEXT: Record<keyof typeof NATIVE_LABELS, Record<UiLanguage, string>> = NATIVE_LABELS;

export type MainTextKey = keyof typeof MAIN_TEXT;
