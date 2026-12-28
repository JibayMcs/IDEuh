// Connexion à un adaptateur de débogage (protocole DAP) : requêtes numérotées et leurs
// réponses, événements, requêtes inverses de l'adaptateur (runInTerminal, startDebugging…).
// Le transport (processus, socket) est assuré par le backend (crates/ideuh-core/src/dap.rs).
import { Channel, invoke } from "@tauri-apps/api/core";

type DapEvent =
  { kind: "message"; data: string } | { kind: "log"; data: string } | { kind: "exit"; data: { code: number | null } };

interface DapMessage {
  seq: number;
  type: "request" | "response" | "event";
  command?: string;
  event?: string;
  request_seq?: number;
  success?: boolean;
  message?: string;
  body?: unknown;
  arguments?: unknown;
}

type Body = any;

export class DapConnection {
  private seq = 1;
  private pending = new Map<number, { resolve: (body: Body) => void; reject: (e: Error) => void }>();
  onEvent: (event: string, body: Body) => void = () => {};
  /** Requête de l'adaptateur vers l'IDE : la valeur rendue devient le corps de la réponse. */
  onReverse: (command: string, args: Body) => Promise<Body> = async (command) => {
    throw new Error(`requête non prise en charge : ${command}`);
  };
  onLog: (line: string) => void = () => {};
  onExit: () => void = () => {};
  exited = false;

  private constructor(readonly id: number) {}

  private static async open(command: string, args: Record<string, unknown>): Promise<DapConnection> {
    let connection: DapConnection | null = null;
    const early: DapEvent[] = [];
    const channel = new Channel<DapEvent>();
    channel.onmessage = (e) => (connection ? connection.receive(e) : early.push(e));
    const id = await invoke<number>(command, { ...args, onEvent: channel });
    const c = new DapConnection(id);
    connection = c;
    early.forEach((e) => c.receive(e));
    return c;
  }

  /** Lance l'adaptateur (`codelldb`, `js-debug`). */
  static start(root: string, adapter: string) {
    return DapConnection.open("dap_start", { root, adapter });
  }

  /** Session enfant sur le même serveur (js-debug, `startDebugging`). */
  static child(parent: DapConnection) {
    return DapConnection.open("dap_connect", { parent: parent.id });
  }

  private send(message: Omit<DapMessage, "seq">) {
    const seq = this.seq++;
    void invoke("dap_send", { id: this.id, message: JSON.stringify({ seq, ...message }) }).catch(() => {});
    return seq;
  }

  request<T = Body>(command: string, args?: unknown): Promise<T> {
    if (this.exited) return Promise.reject(new Error("session de débogage terminée"));
    return new Promise<T>((resolve, reject) => {
      const seq = this.send({ type: "request", command, arguments: args });
      this.pending.set(seq, { resolve, reject });
    });
  }

  private receive(e: DapEvent) {
    if (e.kind === "log") return this.onLog(e.data);
    if (e.kind === "exit") {
      this.exited = true;
      for (const p of this.pending.values()) p.reject(new Error("adaptateur de débogage arrêté"));
      this.pending.clear();
      return this.onExit();
    }
    let msg: DapMessage;
    try {
      msg = JSON.parse(e.data);
    } catch {
      return;
    }
    if (msg.type === "response") {
      const p = this.pending.get(msg.request_seq ?? -1);
      if (!p) return;
      this.pending.delete(msg.request_seq!);
      if (msg.success) p.resolve(msg.body);
      else p.reject(new Error(msg.message || `${msg.command} : échec`));
    } else if (msg.type === "event") {
      this.onEvent(msg.event ?? "", msg.body);
    } else if (msg.type === "request") {
      const reply = (success: boolean, body?: unknown, message?: string) =>
        this.send({ type: "response", request_seq: msg.seq, command: msg.command, success, body, message });
      this.onReverse(msg.command ?? "", msg.arguments).then(
        (body) => reply(true, body),
        (err) => reply(false, undefined, String(err)),
      );
    }
  }

  stop() {
    void invoke("dap_stop", { id: this.id }).catch(() => {});
  }
}
