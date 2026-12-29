//! Annotations Git (blame) de l'éditeur : les lignes voisines d'un même commit forment un bloc,
//! dont seule la première porte l'étiquette. Le blame lui-même : [`crate::git::git_blame`].

use chrono::{DateTime, Local, NaiveDateTime};

use crate::git::{Blame, BlameCommit};
use crate::i18n::{Lang, catalog, dates};

/// Commit des lignes pas encore commitées.
const UNCOMMITTED: &str = "0000000000000000000000000000000000000000";

pub fn is_uncommitted(id: &str) -> bool {
    id == UNCOMMITTED
}

/// Lignes voisines du même commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlameBlock<'a> {
    pub commit: &'a str,
    /// Première ligne (index 0 = ligne 1).
    pub start: usize,
    pub len: usize,
}

pub fn blocks(blame: &Blame) -> Vec<BlameBlock<'_>> {
    let mut start = 0;
    blame
        .lines
        .chunk_by(|a, b| a == b)
        .map(|lines| {
            let block = BlameBlock {
                commit: &lines[0],
                start,
                len: lines.len(),
            };
            start += lines.len();
            block
        })
        .collect()
}

/// Texte de la marge pour un commit : hash court, auteur, date.
pub fn label(id: &str, commit: &BlameCommit, lang: Lang) -> String {
    if is_uncommitted(id) {
        return catalog().translate(lang, "blame.uncommitted", &[]).into_owned();
    }
    label_at(commit, local(commit.time), lang)
}

fn label_at(commit: &BlameCommit, at: NaiveDateTime, lang: Lang) -> String {
    format!("{} {} {}", commit.short, commit.author, dates::short_date(at, lang))
}

/// Détail du commit au survol (Markdown) ; rien pour une ligne pas encore commitée.
pub fn hover(id: &str, commit: &BlameCommit, lang: Lang) -> Option<String> {
    (!is_uncommitted(id)).then(|| hover_at(commit, local(commit.time), lang))
}

fn hover_at(commit: &BlameCommit, at: NaiveDateTime, lang: Lang) -> String {
    let (author, summary) = (escape(&commit.author), escape(&commit.summary));
    let short = &commit.short;
    format!(
        "**{summary}**\n\n`{short}` · {author} · {}",
        dates::full_date_time(at, lang)
    )
}

/// Texte affiché tel quel dans du Markdown : un résumé comme « `*args` dans <T> » n'y met rien en
/// forme, et n'y ajoute ni lien ni image.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~' | '|') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn local(time: i64) -> NaiveDateTime {
    DateTime::from_timestamp(time, 0)
        .unwrap_or_default()
        .with_timezone(&Local)
        .naive_local()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit() -> BlameCommit {
        BlameCommit {
            short: "abcdef1".into(),
            author: "Ada".into(),
            time: 0,
            summary: "Résumé".into(),
        }
    }

    #[test]
    fn neighbouring_lines_of_a_commit_form_a_block() {
        let blame = Blame {
            lines: ["a", "a", "b", "a"].map(String::from).to_vec(),
            ..Default::default()
        };
        let found: Vec<_> = blocks(&blame).iter().map(|b| (b.commit, b.start, b.len)).collect();
        assert_eq!(found, [("a", 0, 2), ("b", 2, 1), ("a", 3, 1)]);
        assert!(blocks(&Blame::default()).is_empty());
    }

    #[test]
    fn labels_and_hover_follow_the_language() {
        let at = DateTime::parse_from_rfc3339("2026-10-05T15:04:09Z")
            .unwrap()
            .naive_utc();
        assert_eq!(label_at(&commit(), at, Lang::Fr), "abcdef1 Ada 05/10/26");
        assert_eq!(label_at(&commit(), at, Lang::En), "abcdef1 Ada 10/05/26");
        assert_eq!(
            hover_at(&commit(), at, Lang::Fr),
            "**Résumé**\n\n`abcdef1` · Ada · 05/10/2026 15:04:09"
        );
        assert!(hover_at(&commit(), at, Lang::En).ends_with("10/5/2026, 3:04:09 PM"));
    }

    #[test]
    fn the_hover_shows_the_text_of_the_commit_as_is() {
        let commit = BlameCommit {
            author: "a_b_".into(),
            summary: "`x` *y* [z](u) <b> &amp; \\".into(),
            ..commit()
        };
        let text = hover_at(&commit, NaiveDateTime::default(), Lang::Fr);
        assert!(text.starts_with(r"**\`x\` \*y\* \[z\](u) \<b\> \&amp; \\**"), "{text}");
        assert!(text.contains(r"· a\_b\_ ·"), "{text}");
    }

    #[test]
    fn an_uncommitted_line_has_its_own_label_and_no_hover() {
        assert_eq!(label(UNCOMMITTED, &commit(), Lang::Fr), "Pas encore commité");
        assert_eq!(hover(UNCOMMITTED, &commit(), Lang::Fr), None);
        assert!(hover("abcdef1", &commit(), Lang::Fr).is_some());
    }
}
