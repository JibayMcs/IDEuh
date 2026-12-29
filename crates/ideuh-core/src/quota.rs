//! Quotas des abonnements, mis en forme pour l'affichage : libellés, échéances et niveaux. La
//! lecture est faite par chaque assistant ([`crate::assistants::usage`]).

use std::sync::LazyLock;

use chrono::{Datelike, Duration, Local, Months, NaiveDate, NaiveDateTime};
use regex::Regex;

use crate::claude_cli::{Usage, UsageLimit};
use crate::i18n::dates::{day, time};
use crate::i18n::{Lang, Param, catalog};

/// Couleur d'une limite : verte, orange dès 60 %, rouge dès 85 %.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Low,
    Mid,
    High,
}

pub fn level(percent: u32) -> Level {
    match percent {
        85.. => Level::High,
        60.. => Level::Mid,
        _ => Level::Low,
    }
}

/// Limite la plus entamée (la première à égalité) : c'est elle qui bloquera d'abord.
pub fn worst(usage: &Usage) -> Option<&UsageLimit> {
    usage
        .limits
        .iter()
        .reduce(|worst, limit| if limit.percent > worst.percent { limit } else { worst })
}

fn text(lang: Lang, key: &str, params: &[(&str, Param)]) -> String {
    catalog().translate(lang, key, params).into_owned()
}

/// « Current week (all models) » devient « Semaine · tous modèles » ; un libellé inconnu est rendu
/// tel quel.
pub fn limit_label(label: &str, lang: Lang) -> String {
    static WEEK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^current week(?: \((.+)\))?$").unwrap());
    if label.eq_ignore_ascii_case("current session") {
        return text(lang, "usage.limits.session", &[]);
    }
    let Some(week) = WEEK.captures(label) else {
        return label.to_string();
    };
    match week.get(1).map(|m| m.as_str()) {
        Some(model) if !model.to_lowercase().contains("all models") => {
            text(lang, "usage.limits.weekModel", &[("model", model.into())])
        }
        _ => text(lang, "usage.limits.weekAll", &[]),
    }
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// « Oct 5, 1:49pm (Europe/Paris) » ou « 1:50pm », en heure locale ; `None` si le texte n'est pas
/// une échéance.
pub fn parse_resets(resets: &str, now: NaiveDateTime) -> Option<NaiveDateTime> {
    static RESETS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:([a-z]{3})\w* (\d{1,2}),? )?(\d{1,2})(?::(\d{2}))?\s*(am|pm)").unwrap());
    let m = RESETS.captures(resets)?;
    let number = |i: usize| m.get(i).and_then(|n| n.as_str().parse::<u32>().ok());
    let afternoon = m[5].eq_ignore_ascii_case("pm");
    let hour = number(3)? % 12 + if afternoon { 12 } else { 0 };
    let minute = number(4).unwrap_or(0);
    let Some(name) = m.get(1) else {
        let today = now.date().and_hms_opt(hour, minute, 0)?;
        // Heure déjà passée : c'est demain.
        let passed = today < now - Duration::minutes(1);
        return Some(if passed { today + Duration::days(1) } else { today });
    };
    let name = name.as_str().to_lowercase();
    let month = MONTHS.iter().position(|month| *month == name)? as u32 + 1;
    let date = NaiveDate::from_ymd_opt(now.year(), month, number(2)?)?.and_hms_opt(hour, minute, 0)?;
    // Décembre vers janvier.
    if date < now - Duration::days(180) {
        return date.checked_add_months(Months::new(12));
    }
    Some(date)
}

/// « dans 1 h 12 (13:49) », « dans 3 j (lun. 5 oct. 14:00) » ; le texte d'origine s'il n'est pas
/// compris.
pub fn resets_label(resets: &str, lang: Lang) -> String {
    resets_label_at(resets, Local::now().naive_local(), lang)
}

fn resets_label_at(resets: &str, now: NaiveDateTime, lang: Lang) -> String {
    let Some(at) = parse_resets(resets, now) else {
        return resets.to_string();
    };
    let minutes = ((at - now).num_seconds().max(0) + 30) / 60;
    let time = time(at, lang);
    if minutes < 60 {
        return text(
            lang,
            "usage.in.minutes",
            &[("n", minutes.into()), ("time", time.into())],
        );
    }
    if minutes < 24 * 60 {
        let rest = format!("{:02}", minutes % 60);
        let params = [("h", (minutes / 60).into()), ("m", rest.into()), ("time", time.into())];
        return text(lang, "usage.in.hours", &params);
    }
    let days = (minutes + 720) / 1440;
    let params = [("n", days.into()), ("day", day(at, lang).into()), ("time", time.into())];
    text(lang, "usage.in.days", &params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
    }

    #[test]
    fn translates_the_labels() {
        let label = |text| limit_label(text, Lang::Fr);
        assert!(label("Current session").contains("Session"));
        assert!(label("Current week (all models)").contains("tous modèles"));
        assert!(label("Current week").contains("tous modèles"));
        assert!(label("Current week (Fable)").contains("Fable"));
        assert_eq!(label("Autre chose"), "Autre chose");
    }

    #[test]
    fn reads_the_deadlines() {
        let now = at(10, 5, 12, 0);
        let parse = |text| parse_resets(text, now);
        assert_eq!(parse("1:50pm (Europe/Paris)"), Some(at(10, 5, 13, 50)));
        // Heure déjà passée : c'est demain.
        assert_eq!(parse("9am"), Some(at(10, 6, 9, 0)));
        assert_eq!(parse("12am"), Some(at(10, 6, 0, 0)));
        assert_eq!(parse("Oct 12, 2pm (Europe/Paris)"), Some(at(10, 12, 14, 0)));
        assert_eq!(parse("bientôt"), None);
        // Une échéance de janvier lue en décembre est celle de l'année suivante.
        let next = parse_resets("Jan 2, 3pm", at(12, 29, 12, 0)).unwrap();
        assert_eq!((next.year(), next.month(), next.day()), (2027, 1, 2));
    }

    #[test]
    fn writes_the_deadlines() {
        let now = at(10, 5, 12, 37);
        let label = |text| resets_label_at(text, now, Lang::Fr);
        assert_eq!(label("1:07pm"), "dans 30 min (13:07)");
        assert_eq!(label("1:49pm"), "dans 1 h 12 (13:49)");
        assert_eq!(label("Oct 8, 2pm"), "dans 3 j (jeu. 8 oct. 14:00)");
        assert_eq!(label("bientôt"), "bientôt");
    }

    #[test]
    fn levels_and_worst_limit() {
        assert_eq!([10, 60, 85].map(level), [Level::Low, Level::Mid, Level::High]);
        let limit = |label: &str, percent| UsageLimit {
            label: label.into(),
            percent,
            resets: None,
        };
        let mut usage = Usage::default();
        assert!(worst(&usage).is_none());
        usage.limits = vec![limit("a", 10), limit("b", 70), limit("c", 70)];
        assert_eq!(worst(&usage).unwrap().label, "b");
    }
}
