import { locale } from "./i18n";

/** Durée lisible : « 12 s », « 4 min 11 s », « 1 h 05 min ». */
export function formatDuration(secs: number): string {
  const s = Math.max(0, Math.round(secs));
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} min ${String(s % 60).padStart(2, "0")} s`;
  return `${Math.floor(m / 60)} h ${String(m % 60).padStart(2, "0")} min`;
}

/** Coût en dollars, dans la langue de l'interface. */
export const formatCost = (usd: number) =>
  new Intl.NumberFormat(locale(), { style: "currency", currency: "USD", maximumFractionDigits: 2 }).format(usd);

/** Nombre de jetons, abrégé (« 12 k », « 1,2 M »). */
export const formatTokens = (n: number) =>
  new Intl.NumberFormat(locale(), { notation: "compact", maximumFractionDigits: 1 }).format(n);
