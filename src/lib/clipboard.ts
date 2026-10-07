// Presse-papiers par le système (module Tauri) : sous Linux, le moteur web refuse la lecture
// par l'API du navigateur (NotAllowedError), et l'écriture n'y est fiable que pendant un
// geste de l'utilisateur.
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";

export const readClipboard = async () => (await readText()) ?? "";
export const copyText = (text: string) => writeText(text);
