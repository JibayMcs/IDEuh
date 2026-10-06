// Icône d'un fichier ou d'un dossier selon son nom, à la manière des IDE JetBrains
// (icônes « expUI » de JetBrains, src/assets/file-icons, licence Apache 2.0).
import { effectiveTheme } from "./settings";

const urls = import.meta.glob<string>("../assets/file-icons/*.svg", { eager: true, query: "?url", import: "default" });
const ICONS = new Map(Object.entries(urls).map(([path, url]) => [path.replace(/^.*\/|\.svg$/g, ""), url]));

/** Noms de fichiers reconnus tels quels (insensible à la casse). */
const BY_NAME: Record<string, string> = {
  dockerfile: "docker",
  "docker-compose.yml": "docker",
  "docker-compose.yaml": "docker",
  "compose.yml": "docker",
  "compose.yaml": "docker",
  ".dockerignore": "docker",
  ".gitignore": "gitignore",
  ".gitattributes": "gitignore",
  ".gitmodules": "gitignore",
  ".npmignore": "gitignore",
  ".editorconfig": "editorConfig",
  "cargo.toml": "rust",
  "cargo.lock": "rust",
  "build.gradle": "gradle",
  "settings.gradle": "gradle",
  "build.gradle.kts": "gradle",
  "settings.gradle.kts": "gradle",
  gradlew: "shell",
  makefile: "config",
  license: "text",
  "license.md": "text",
  ".env": "properties",
  "project.godot": "godot",
};

/** Suffixes composés, testés avant l'extension simple. */
const BY_SUFFIX: Array<[string, string]> = [
  [".d.ts", "typeScript"],
  [".schema.json", "jsonSchema"],
  [".min.js", "javaScript"],
  [".js.map", "sourceMap"],
  [".css.map", "sourceMap"],
];

const BY_EXT: Record<string, string> = {
  ts: "typeScript",
  mts: "typeScript",
  cts: "typeScript",
  tsx: "react",
  jsx: "react",
  js: "javaScript",
  mjs: "javaScript",
  cjs: "javaScript",
  json: "json",
  jsonc: "json",
  json5: "json",
  css: "css",
  scss: "css",
  sass: "css",
  less: "css",
  html: "html",
  htm: "html",
  xhtml: "xhtml",
  md: "markdown",
  markdown: "markdown",
  mdx: "markdown",
  yml: "yaml",
  yaml: "yaml",
  toml: "toml",
  xml: "xml",
  xsd: "xml",
  plist: "xml",
  txt: "text",
  log: "text",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  bmp: "image",
  ico: "image",
  svg: "image",
  avif: "image",
  zip: "archive",
  tar: "archive",
  gz: "archive",
  tgz: "archive",
  bz2: "archive",
  xz: "archive",
  "7z": "archive",
  rar: "archive",
  jar: "archive",
  war: "archive",
  sh: "shell",
  bash: "shell",
  zsh: "shell",
  fish: "shell",
  bat: "microsoftWindows",
  cmd: "microsoftWindows",
  ps1: "microsoftWindows",
  java: "java",
  class: "javaClass",
  kt: "kotlin",
  kts: "kotlin",
  cs: "Csharp",
  csx: "Csharp",
  gd: "godot",
  tscn: "godot",
  tres: "godot",
  gdshader: "godot",
  gdextension: "godot",
  csproj: "xml",
  sln: "config",
  c: "c",
  h: "h",
  cpp: "cpp",
  cc: "cpp",
  cxx: "cpp",
  hpp: "cpp",
  hh: "cpp",
  rs: "rust",
  py: "python",
  pyi: "python",
  go: "go",
  rb: "ruby",
  php: "php",
  scala: "scala",
  sc: "scala",
  swift: "swiftLang",
  pl: "perl",
  pm: "perl",
  groovy: "groovy",
  gradle: "gradle",
  vue: "vue",
  sql: "sql",
  csv: "csv",
  tsv: "csv",
  properties: "properties",
  ini: "properties",
  env: "properties",
  conf: "config",
  cfg: "config",
  ttf: "font",
  otf: "font",
  woff: "font",
  woff2: "font",
  graphql: "graphql",
  gql: "graphql",
  http: "http",
  rest: "http",
  ipynb: "jupyter",
  patch: "patch",
  diff: "patch",
  tf: "terraform",
  tfvars: "terraform",
  map: "sourceMap",
  rst: "rst",
  regexp: "regexp",
  bin: "binaryData",
  exe: "binaryData",
  dll: "binaryData",
  so: "binaryData",
  o: "binaryData",
  a: "binaryData",
  wasm: "binaryData",
  mf: "manifest",
};

/** Dossiers mis en avant comme dans JetBrains (racine des sources, tests…). */
const FOLDERS: Record<string, string> = {
  src: "sourceRoot",
  test: "testRoot",
  tests: "testRoot",
  __tests__: "testRoot",
  spec: "testRoot",
  resources: "resourcesRoot",
  ".github": "folderGithub",
  log: "logFolder",
  logs: "logFolder",
};

function iconName(name: string, isDir: boolean, ignored: boolean): string {
  const lower = name.toLowerCase();
  if (isDir) return ignored ? "excludeRoot" : (FOLDERS[lower] ?? "folder");
  if (BY_NAME[lower]) return BY_NAME[lower];
  if (lower.startsWith(".env.")) return "properties";
  if (lower.startsWith("dockerfile")) return "docker";
  for (const [suffix, icon] of BY_SUFFIX) if (lower.endsWith(suffix)) return icon;
  const dot = lower.lastIndexOf(".");
  const ext = dot > 0 ? lower.slice(dot + 1) : "";
  return BY_EXT[ext] ?? (dot > 0 ? "unknown" : "text");
}

/** URL de l'icône, variante sombre ou claire selon le thème appliqué (réactif). */
export function fileIconUrl(name: string, isDir = false, ignored = false): string {
  return ICONS.get(fileIconKey(name, isDir, ignored))!;
}

/** Fichier d'icône retenu (`typeScript_dark`…) : variante sombre si elle existe, sinon la claire. */
export function fileIconKey(name: string, isDir = false, ignored = false): string {
  const icon = iconName(name, isDir, ignored);
  const dark = effectiveTheme() === "dark";
  if (dark && ICONS.has(`${icon}_dark`)) return `${icon}_dark`;
  if (ICONS.has(icon)) return icon;
  return dark ? "unknown_dark" : "unknown";
}

/** Toutes les icônes référencées par les correspondances (pour les tests). */
export const mappedIcons = () => [
  ...new Set([
    ...Object.values(BY_NAME),
    ...BY_SUFFIX.map(([, i]) => i),
    ...Object.values(BY_EXT),
    ...Object.values(FOLDERS),
  ]),
];
export const hasIcon = (key: string) => ICONS.has(key);
