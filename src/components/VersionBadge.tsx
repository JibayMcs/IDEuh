import { getVersion } from "@tauri-apps/api/app";
import { ask } from "@tauri-apps/plugin-dialog";
import { createResource, createSignal, onCleanup, Show } from "solid-js";
import { api, type UpdateInfo } from "../lib/api";
import { listen } from "../lib/events";
import { formatBytes } from "../lib/format";
import { t } from "../lib/i18n";
import { dismissOnOutside } from "../lib/popover";
import { notify, reportError, state } from "../lib/store";
import { CircleArrowUp } from "./Icon";

/**
 * Version d'IDEuh, discrète dans la barre de titre ; un clic cherche une mise à jour. Quand
 * une nouvelle version est trouvée (recherche du cœur au démarrage puis toutes les six heures),
 * elle devient un bouton : notes de version, puis installation et redémarrage à la demande.
 */
export default function VersionBadge() {
  const [version] = createResource(() => getVersion().catch(() => ""));
  const [update, setUpdate] = createSignal<UpdateInfo | null>(null);
  const [open, setOpen] = createSignal(false);
  const [checking, setChecking] = createSignal(false);
  const [progress, setProgress] = createSignal<{ received: number; total: number | null } | null>(null);
  let el!: HTMLDivElement;

  void api.updateStatus().then(
    (u) => u && setUpdate(u),
    () => {},
  );
  const unlisten = listen<UpdateInfo>("update:available", ({ payload }) => setUpdate(payload));
  onCleanup(() => void unlisten.then((f) => f()));
  dismissOnOutside(
    () => !progress() && setOpen(false),
    () => [el],
  );

  const check = async () => {
    if (update()) return setOpen(!open());
    setChecking(true);
    try {
      const u = await api.updateCheck();
      setUpdate(u);
      if (u) setOpen(true);
      else notify(t("app.update.upToDate", { version: version() ?? "" }), "info");
    } catch (e) {
      reportError(e);
    } finally {
      setChecking(false);
    }
  };

  const install = async () => {
    const running = state.graphs.filter((g) => g.status === "running").length;
    const ok = await ask(running ? t("app.update.confirmRunning", { count: running }) : t("app.update.confirm"), {
      title: t("app.update.title", { version: update()!.version }),
      kind: running ? "warning" : "info",
      okLabel: t("app.update.install"),
      cancelLabel: t("common.actions.cancel"),
    });
    if (!ok) return;
    setProgress({ received: 0, total: null });
    try {
      // IDEuh redémarre à la fin : rien ne revient en cas de succès.
      await api.updateInstall(setProgress);
    } catch (e) {
      setProgress(null);
      reportError(e);
    }
  };

  const percent = () => {
    const p = progress();
    return p?.total ? Math.min(100, (p.received * 100) / p.total) : null;
  };

  return (
    <div class="version-wrap" ref={el}>
      <Show
        when={update()}
        fallback={
          <button
            class="version-btn"
            title={t("app.update.checkHint", { version: version() ?? "" })}
            disabled={checking()}
            onClick={() => void check()}
          >
            {checking() ? t("app.update.checking") : `v${version() ?? ""}`}
          </button>
        }
      >
        {(u) => (
          <button class="version-btn available" title={t("app.update.availableHint")} onClick={() => setOpen(!open())}>
            <CircleArrowUp size={13} /> {t("app.update.available", { version: u().version })}
          </button>
        )}
      </Show>
      <Show when={open() && update()}>
        {(u) => (
          <div class="menu version-menu">
            <div class="menu-label usage-head">
              <span>{t("app.update.title", { version: u().version })}</span>
              <span class="tree-dim">{t("app.update.current", { version: u().current })}</span>
            </div>
            <Show when={u().notes}>
              <pre class="version-notes">{u().notes}</pre>
            </Show>
            <Show
              when={progress()}
              fallback={
                <div class="version-actions">
                  <button onClick={() => setOpen(false)}>{t("app.update.later")}</button>
                  <button class="primary" onClick={() => void install()}>
                    {t("app.update.install")}
                  </button>
                </div>
              }
            >
              {(p) => (
                <div class="version-progress">
                  <div class="version-bar">
                    <span style={{ width: `${percent() ?? 100}%` }} classList={{ indeterminate: percent() === null }} />
                  </div>
                  <span class="tree-dim">
                    {t("app.update.downloading", {
                      done: formatBytes(p().received),
                      total: p().total ? formatBytes(p().total!) : "?",
                    })}
                  </span>
                </div>
              )}
            </Show>
          </div>
        )}
      </Show>
    </div>
  );
}
