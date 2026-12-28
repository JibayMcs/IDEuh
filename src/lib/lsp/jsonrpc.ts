// JSON-RPC 2.0 sur le relais Tauri (crates/ideuh-core/src/lsp.rs) : requêtes avec réponse,
// notifications, et requêtes venant du serveur.
import { Channel, invoke } from "@tauri-apps/api/core";
import { t } from "../i18n";

type LspEvent =
  { kind: "message"; data: string } | { kind: "log"; data: string } | { kind: "exit"; data: { code: number | null } };

export interface Started {
  id: number;
  server: string;
  managed: boolean;
  initializationOptions: unknown;
}

interface Pending {
  resolve: (v: unknown) => void;
  reject: (e: Error) => void;
  method: string;
}

export class ResponseError extends Error {
  constructor(
    public code: number,
    message: string,
  ) {
    super(message);
  }
}

/** Jeton d'annulation de Monaco (forme minimale). */
export interface CancellationToken {
  isCancellationRequested: boolean;
  onCancellationRequested: (listener: () => void) => { dispose(): void };
}

/** Code renvoyé par les serveurs quand une requête est annulée ou devenue obsolète. */
const CANCELLED = [-32800, -32801];

export class Connection {
  private nextId = 1;
  private pending = new Map<number, Pending>();
  private requestHandlers = new Map<string, (params: any) => unknown>();
  private notificationHandlers = new Map<string, (params: any) => void>();
  private closed = false;
  onLog: (line: string) => void = () => {};
  onExit: (code: number | null) => void = () => {};

  private constructor(public readonly started: Started) {}

  static async start(root: string, language: string): Promise<Connection> {
    const channel = new Channel<LspEvent>();
    let conn: Connection | undefined;
    const early: LspEvent[] = [];
    channel.onmessage = (ev) => (conn ? conn.handle(ev) : early.push(ev));
    const started = await invoke<Started>("lsp_start", { root, language, onEvent: channel });
    conn = new Connection(started);
    for (const ev of early) conn.handle(ev);
    return conn;
  }

  private handle(ev: LspEvent) {
    if (ev.kind === "log") return this.onLog(ev.data);
    if (ev.kind === "exit") {
      this.closed = true;
      for (const p of this.pending.values()) p.reject(new Error(t("lsp.status.serverStopped")));
      this.pending.clear();
      return this.onExit(ev.data.code);
    }
    let msg: any;
    try {
      msg = JSON.parse(ev.data);
    } catch {
      return this.onLog(t("lsp.log.unreadable", { data: ev.data.slice(0, 200) }));
    }
    if ("id" in msg && msg.method === undefined) {
      const p = this.pending.get(msg.id);
      if (!p) return;
      this.pending.delete(msg.id);
      if (msg.error) p.reject(new ResponseError(msg.error.code, msg.error.message));
      else p.resolve(msg.result ?? null);
    } else if ("id" in msg) {
      void this.answer(msg.id, msg.method, msg.params);
    } else {
      this.notificationHandlers.get(msg.method)?.(msg.params);
    }
  }

  private async answer(id: number | string, method: string, params: unknown) {
    const handler = this.requestHandlers.get(method);
    try {
      if (!handler) throw new ResponseError(-32601, `méthode non gérée : ${method}`);
      const result = await handler(params);
      this.write({ jsonrpc: "2.0", id, result: result ?? null });
    } catch (e) {
      const code = e instanceof ResponseError ? e.code : -32603;
      this.write({ jsonrpc: "2.0", id, error: { code, message: String((e as Error).message ?? e) } });
    }
  }

  private write(msg: unknown) {
    if (this.closed) return;
    invoke("lsp_send", { id: this.started.id, message: JSON.stringify(msg) }).catch((e) => this.onLog(String(e)));
  }

  request<T = any>(method: string, params?: unknown, token?: CancellationToken): Promise<T> {
    if (this.closed) return Promise.reject(new Error(t("lsp.status.serverStopped")));
    if (token?.isCancellationRequested) return Promise.resolve(null as T);
    const id = this.nextId++;
    const promise = new Promise<T>((resolve, reject) => {
      this.pending.set(id, { resolve: resolve as (v: unknown) => void, reject, method });
    });
    this.write({ jsonrpc: "2.0", id, method, params });
    // Monaco annule souvent (frappe rapide) : on prévient le serveur pour qu'il abandonne.
    const sub = token?.onCancellationRequested(() => {
      if (this.pending.has(id)) this.notify("$/cancelRequest", { id });
    });
    return promise
      .catch((e) => {
        if (e instanceof ResponseError && CANCELLED.includes(e.code)) return null as T;
        throw e;
      })
      .finally(() => sub?.dispose());
  }

  notify(method: string, params?: unknown) {
    this.write({ jsonrpc: "2.0", method, params });
  }

  onRequest(method: string, handler: (params: any) => unknown) {
    this.requestHandlers.set(method, handler);
  }

  onNotification(method: string, handler: (params: any) => void) {
    this.notificationHandlers.set(method, handler);
  }

  get isClosed() {
    return this.closed;
  }

  /** Arrêt propre (shutdown/exit), puis arrêt forcé du processus et de ses enfants. */
  async stop() {
    if (!this.closed) {
      await Promise.race([this.request("shutdown").catch(() => {}), new Promise((r) => setTimeout(r, 1500))]);
      this.notify("exit");
    }
    this.closed = true;
    await invoke("lsp_stop", { id: this.started.id }).catch(() => {});
  }
}
