// Fichiers affichés en aperçu (image, vidéo, son) plutôt qu'en texte : lus directement par le
// moteur web par le protocole asset, limité au projet ouvert (project.rs).
import { convertFileSrc } from "@tauri-apps/api/core";

/** Au-delà, vidéo ou son ne sont pas chargés en mémoire pour l'aperçu (voir MediaView). */
export const MEDIA_MAX_BYTES = 1024 * 1024 * 1024;

export type MediaKind = "image" | "video" | "audio";

const KINDS: Record<string, MediaKind> = {
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  bmp: "image",
  ico: "image",
  avif: "image",
  mp4: "video",
  m4v: "video",
  webm: "video",
  ogv: "video",
  mov: "video",
  mkv: "video",
  mp3: "audio",
  wav: "audio",
  ogg: "audio",
  oga: "audio",
  flac: "audio",
  m4a: "audio",
  aac: "audio",
  opus: "audio",
};

/** Nature du média d'après l'extension, `null` pour un fichier texte ou un autre binaire. */
export function mediaKind(path: string): MediaKind | null {
  const name = path.slice(path.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? (KINDS[name.slice(dot + 1).toLowerCase()] ?? null) : null;
}

/** Adresse du fichier pour le moteur web ; `version` force la relecture après une modification. */
export const mediaSrc = (path: string, version = 0) => `${convertFileSrc(path)}${version ? `?v=${version}` : ""}`;
