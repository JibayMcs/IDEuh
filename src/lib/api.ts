// Façade typée sur les commandes Rust (src-tauri/src/*.rs).
import { Channel, invoke } from "@tauri-apps/api/core";

export interface ProjectInfo {
  root: string;
  name: string;
}

export interface DirEntry {
  name: string;
  path: string;
  isDir: boolean;
  ignored: boolean;
}

export type FileContent =
  | { kind: "text"; content: string }
  | { kind: "binary" }
  | { kind: "tooLarge"; size: number };

export type ChangeKind = "modified" | "added" | "deleted" | "renamed" | "untracked" | "conflicted";

export interface FileChange {
  path: string;
  relPath: string;
  kind: ChangeKind;
  staged: boolean;
}

export interface GitStatus {
  isRepo: boolean;
  branch: string | null;
  changes: FileChange[];
}

export interface Conversation {
  id: string;
  title: string;
  createdAt: string;
  branch: string | null;
  lastActivity: string;
  hasTranscript: boolean;
  tracked: boolean;
  empty: boolean;
}

export interface TouchedFile {
  path: string;
  created: boolean;
  exists: boolean;
  inProject: boolean;
}

export interface LaunchSpec {
  program: string;
  args: string[];
  bypass: boolean;
}

export type McpState = "connected" | "failed" | "needs-auth" | "unknown";

export interface McpServer {
  name: string;
  /** Commande ou URL du serveur. */
  target: string;
  state: McpState;
  /** Texte d'état de Claude (« Connected », « Failed to connect — … »). */
  detail: string;
}

/** Commande slash de l'utilisateur, du projet ou d'un plugin. */
export interface CustomCommand {
  name: string;
  description: string;
  argumentHint: string | null;
  source: string;
  kind: "skill" | "command";
}

export type PtyEvent = { event: "output"; data: string } | { event: "exit"; data: { code: number | null } };

export interface SpawnRequest {
  program?: string;
  args?: string[];
  cwd: string;
  cols: number;
  rows: number;
}

export interface FsChanged {
  paths: string[];
  git: boolean;
}

export const api = {
  projectOpen: (path: string) => invoke<ProjectInfo>("project_open", { path }),
  recentProjects: () => invoke<string[]>("recent_projects"),
  startupProject: () => invoke<string | null>("startup_project"),

  readDir: (path: string) => invoke<DirEntry[]>("read_dir", { path }),
  readFile: (path: string) => invoke<FileContent>("read_file", { path }),
  writeFile: (path: string, content: string) => invoke<void>("write_file", { path, content }),
  pathsExist: (paths: string[]) => invoke<boolean[]>("paths_exist", { paths }),
  fsCreate: (dir: string, name: string, isDir: boolean) => invoke<string>("fs_create", { dir, name, isDir }),
  fsRename: (path: string, newName: string) => invoke<string>("fs_rename", { path, newName }),
  fsTrash: (path: string) => invoke<void>("fs_trash", { path }),
  listFiles: (root: string) => invoke<string[]>("list_files", { root }),

  gitStatus: (root: string) => invoke<GitStatus>("git_status", { root }),
  gitHeadContent: (root: string, path: string) => invoke<FileContent | null>("git_head_content", { root, path }),

  ptySpawn: (req: SpawnRequest, onEvent: (e: PtyEvent) => void) => {
    const channel = new Channel<PtyEvent>();
    channel.onmessage = onEvent;
    return invoke<number>("pty_spawn", { req, onEvent: channel });
  },
  ptyWrite: (id: number, data: string) => invoke<void>("pty_write", { id, data }),
  ptyResize: (id: number, cols: number, rows: number) => invoke<void>("pty_resize", { id, cols, rows }),
  ptyKill: (id: number) => invoke<void>("pty_kill", { id }),

  conversationsList: (root: string) => invoke<Conversation[]>("conversations_list", { root }),
  conversationCreate: (root: string, title?: string) => invoke<string>("conversation_create", { root, title }),
  conversationLaunch: (root: string, id: string) => invoke<LaunchSpec>("conversation_launch", { root, id }),
  mcpList: (root: string) => invoke<McpServer[]>("mcp_list", { root }),
  customCommands: (root: string) => invoke<CustomCommand[]>("claude_custom_commands", { root }),
  conversationRename: (root: string, id: string, title: string) =>
    invoke<void>("conversation_rename", { root, id, title }),
  conversationHide: (root: string, id: string) => invoke<void>("conversation_hide", { root, id }),
  conversationFiles: (root: string, id: string) => invoke<TouchedFile[]>("conversation_files", { root, id }),
  conversationBaseline: (root: string, id: string, path: string) =>
    invoke<FileContent | null>("conversation_baseline", { root, id, path }),
};

export function basename(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

export function dirname(path: string): string {
  const i = path.lastIndexOf("/");
  return i <= 0 ? "/" : path.slice(0, i);
}
