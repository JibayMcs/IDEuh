import { locale, t } from "./i18n";

/** « il y a 5 min », « hier », puis la date. `seconds` : horodatage Unix en secondes. */
export function relativeTime(seconds: number, nowMs = Date.now()): string {
  const diff = nowMs / 1000 - seconds;
  if (diff < 60) return t("common.time.justNow");
  if (diff < 3600) return t("common.time.minutesAgo", { n: Math.floor(diff / 60) });
  if (diff < 86400) return t("common.time.hoursAgo", { n: Math.floor(diff / 3600) });
  if (diff < 2 * 86400) return t("common.time.yesterday");
  if (diff < 7 * 86400) return t("common.time.daysAgo", { n: Math.floor(diff / 86400) });
  return new Date(seconds * 1000).toLocaleDateString(locale(), { day: "numeric", month: "short", year: "numeric" });
}
