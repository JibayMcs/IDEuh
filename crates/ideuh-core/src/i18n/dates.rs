//! Dates et heures écrites dans la langue de l'interface.

use chrono::{DateTime, Datelike, Local, NaiveDateTime, Utc};

use super::{Lang, catalog};

/// « 13:49 », « 01:49 PM ».
pub(crate) fn time(at: NaiveDateTime, lang: Lang) -> String {
    match lang {
        Lang::Fr => at.format("%H:%M").to_string(),
        Lang::En => at.format("%I:%M %p").to_string(),
    }
}

const DAYS_FR: [&str; 7] = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];
const MONTHS_FR: [&str; 12] = [
    "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc.",
];

/// « lun. 5 oct. », « Mon, Oct 5 ».
pub(crate) fn day(at: NaiveDateTime, lang: Lang) -> String {
    match lang {
        Lang::Fr => format!(
            "{} {} {}",
            DAYS_FR[at.weekday().num_days_from_monday() as usize],
            at.day(),
            MONTHS_FR[at.month0() as usize]
        ),
        Lang::En => at.format("%a, %b %-d").to_string(),
    }
}

/// « 05/10/26 », « 10/05/26 ».
pub(crate) fn short_date(at: NaiveDateTime, lang: Lang) -> String {
    match lang {
        Lang::Fr => at.format("%d/%m/%y").to_string(),
        Lang::En => at.format("%m/%d/%y").to_string(),
    }
}

/// « 05/10/2026 13:49:00 », « 10/5/2026, 1:49:00 PM ».
pub(crate) fn full_date_time(at: NaiveDateTime, lang: Lang) -> String {
    match lang {
        Lang::Fr => at.format("%d/%m/%Y %H:%M:%S").to_string(),
        Lang::En => at.format("%-m/%-d/%Y, %-I:%M:%S %p").to_string(),
    }
}

/// « il y a 5 min », « hier », puis la date, comme `src/lib/time.ts`.
pub fn relative_time(at: DateTime<Utc>, lang: Lang) -> String {
    relative_time_at(at, Utc::now(), lang)
}

fn relative_time_at(at: DateTime<Utc>, now: DateTime<Utc>, lang: Lang) -> String {
    let seconds = (now - at).num_seconds();
    let ago = |key: &str, n: i64| catalog().translate(lang, key, &[("n", n.into())]).into_owned();
    match seconds {
        ..60 => ago("common.time.justNow", 0),
        60..3_600 => ago("common.time.minutesAgo", seconds / 60),
        3_600..86_400 => ago("common.time.hoursAgo", seconds / 3_600),
        86_400..172_800 => ago("common.time.yesterday", 1),
        172_800..604_800 => ago("common.time.daysAgo", seconds / 86_400),
        _ => {
            let at = at.with_timezone(&Local);
            match lang {
                Lang::Fr => format!("{} {} {}", at.day(), MONTHS_FR[at.month0() as usize], at.year()),
                Lang::En => at.format("%b %-d, %Y").to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn writes_the_age() {
        let now = DateTime::parse_from_rfc3339("2026-12-21T12:00:00Z").unwrap().to_utc();
        let ago = |seconds| relative_time_at(now - Duration::seconds(seconds), now, Lang::Fr);
        assert_eq!(ago(-5), "à l'instant");
        assert_eq!(ago(59), "à l'instant");
        assert_eq!(ago(300), "il y a 5 min");
        assert_eq!(ago(7_200), "il y a 2 h");
        assert_eq!(ago(90_000), "hier");
        assert_eq!(ago(3 * 86_400), "il y a 3 j");
        assert_eq!(ago(10 * 86_400), "11 déc. 2026");
    }
}
