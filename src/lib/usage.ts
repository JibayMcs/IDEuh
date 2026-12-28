/* @refresh reload */
// Quotas des abonnements : Claude (`claude -p "/usage"` : local, ≈ 1 s, sans coût) et Codex
// (journaux de ~/.codex). Actualisés au démarrage, toutes les 5 minutes, et peu après la fin
// d'une réponse.
import { createStore } from "solid-js/store";
import { listen } from "./events";
import { api, type Usage } from "./api";
import { locale, t } from "./i18n";
import { isMainWindow } from "./windowRole";
import { isActiveTab, thisTab } from "./projectTabs";
import { createEffect, createRoot, on } from "solid-js";

export interface Meter {
  usage: { data?: Usage; loading: boolean; error?: string; checkedAt?: number };
  refresh: () => Promise<void>;
  /** Actualise si la dernière mesure date de plus de `age` ms. */
  refreshIfOlder: (age: number) => void;
  /** Limite la plus entamée : c'est elle qui bloquera en premier. */
  worst: () => Usage["limits"][number] | undefined;
}

const PERIOD = 5 * 60_000;
/** Pas plus d'une actualisation automatique par minute (fins de réponse en rafale). */
const MIN_GAP = 60_000;

/** Quota d'un assistant, lu par `fetch`. */
function meter(fetch: () => Promise<Usage>): Meter {
  const [usage, setUsage] = createStore<Meter["usage"]>({ loading: false });
  const refresh = async () => {
    if (usage.loading) return;
    setUsage({ loading: true });
    try {
      const data = await fetch();
      setUsage({ data, error: undefined, loading: false, checkedAt: Date.now() });
    } catch (e) {
      setUsage({ error: String(e), loading: false, checkedAt: Date.now() });
    }
  };
  const refreshIfOlder = (age: number) => {
    if (!usage.checkedAt || Date.now() - usage.checkedAt > age) void refresh();
  };
  const worst = () => {
    const limits = usage.data?.limits ?? [];
    return limits.reduce<(typeof limits)[number] | undefined>(
      (w, l) => (!w || l.percent > w.percent ? l : w),
      undefined,
    );
  };
  return { usage, refresh, refreshIfOlder, worst };
}

/** Claude : `claude -p "/usage"`. Codex : limites notées dans ses journaux à chaque tour. */
const meters = new Map<string, Meter>();

/** Suivi du quota d'un assistant, créé au premier usage. */
export function meterOf(id: string): Meter {
  let m = meters.get(id);
  if (!m) {
    m = meter(() => api.assistantUsage(id));
    meters.set(id, m);
  }
  return m;
}

// Quota du compte : mesuré par l'onglet affiché seulement (les autres onglets de projets
// recevraient les mêmes événements).
const measures = () => isMainWindow && (!thisTab || isActiveTab());
const all = (f: (m: Meter) => void) => meters.forEach(f);
["claude", "codex"].forEach(meterOf);
if (measures()) all((m) => void m.refresh());
setInterval(() => measures() && all((m) => m.refreshIfOlder(PERIOD - 5000)), PERIOD);
createRoot(() =>
  createEffect(on(isActiveTab, (active) => active && all((m) => m.refreshIfOlder(PERIOD - 5000)), { defer: true })),
);

let stopTimer: number | undefined;
listen<{ event: string }>("claude:hook", ({ payload }) => {
  if (!measures() || payload.event !== "Stop") return;
  clearTimeout(stopTimer);
  stopTimer = window.setTimeout(() => all((m) => m.refreshIfOlder(MIN_GAP)), 3000);
});

/** « Current week (all models) » → « Semaine · tous modèles » (libellés de Claude, en anglais). */
export function limitLabel(label: string): string {
  if (/^current session$/i.test(label)) return t("usage.limits.session");
  const week = label.match(/^current week(?: \((.+)\))?$/i);
  if (week)
    return week[1] && !/all models/i.test(week[1])
      ? t("usage.limits.weekModel", { model: week[1] })
      : t("usage.limits.weekAll");
  return label;
}

const MONTHS = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/** « Oct 5, 1:49pm (Europe/Paris) » ou « 1:50pm » → Date (fuseau local), ou undefined. */
export function parseResets(text: string | null): Date | undefined {
  if (!text) return;
  const m = text.match(/^(?:([A-Za-z]{3})\w* (\d{1,2}),? )?(\d{1,2})(?::(\d{2}))?\s*(am|pm)/i);
  if (!m) return;
  const now = new Date();
  let hours = Number(m[3]) % 12;
  if (m[5].toLowerCase() === "pm") hours += 12;
  const d = new Date(now.getFullYear(), now.getMonth(), now.getDate(), hours, Number(m[4] ?? 0));
  if (m[1]) {
    const month = MONTHS.indexOf(m[1].toLowerCase());
    if (month < 0) return;
    d.setMonth(month, Number(m[2]));
    // Décembre → janvier.
    if (d.getTime() < now.getTime() - 86_400_000 * 180) d.setFullYear(d.getFullYear() + 1);
  } else if (d.getTime() < now.getTime() - 60_000) {
    d.setDate(d.getDate() + 1);
  }
  return d;
}

/** « dans 1 h 12 (13:49) », « dans 3 j (lun. 14:00) ». */
export function resetsLabel(text: string | null): string | undefined {
  const d = parseResets(text);
  if (!d) return text ?? undefined;
  const minutes = Math.max(0, Math.round((d.getTime() - Date.now()) / 60_000));
  const time = d.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
  if (minutes < 60) return t("usage.in.minutes", { n: minutes, time });
  if (minutes < 24 * 60)
    return t("usage.in.hours", { h: Math.floor(minutes / 60), m: String(minutes % 60).padStart(2, "0"), time });
  const day = d.toLocaleDateString(locale(), { weekday: "short", day: "numeric", month: "short" });
  return t("usage.in.days", { n: Math.round(minutes / 1440), day, time });
}

/** Couleur selon le niveau : vert, orange au-delà de 60 %, rouge au-delà de 85 %. */
export const levelOf = (percent: number) => (percent >= 85 ? "high" : percent >= 60 ? "mid" : "low");
