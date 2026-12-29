//! Différences entre deux textes, pour une vue de diff : les blocs modifiés, et le texte de patch
//! qui montre les deux fichiers en entier autour d'eux.

use git2::{DiffOptions, Patch};

use crate::error::Result;
use crate::git_cli::Hunk;

/// Fins de ligne Unix : comme dans l'éditeur, elles ne comptent pas comme une modification.
pub fn unix_lines(text: String) -> String {
    match text.contains("\r\n") {
        true => text.replace("\r\n", "\n"),
        false => text,
    }
}

/// Blocs modifiés entre deux textes, comme `git diff -U0`.
pub fn hunks(old: &str, new: &str) -> Result<Vec<Hunk>> {
    let mut options = DiffOptions::new();
    options.context_lines(0).force_text(true);
    let patch = Patch::from_buffers(old.as_bytes(), None, new.as_bytes(), None, Some(&mut options))?;
    (0..patch.num_hunks())
        .map(|index| {
            let (hunk, _) = patch.hunk(index)?;
            Ok(Hunk {
                old_start: hunk.old_start(),
                old_lines: hunk.old_lines(),
                new_start: hunk.new_start(),
                new_lines: hunk.new_lines(),
            })
        })
        .collect()
}

/// Lignes d'un texte, et si la dernière finit par un saut de ligne.
struct Side<'a> {
    lines: Vec<&'a str>,
    ended: bool,
}

impl<'a> Side<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            lines: text.split_terminator('\n').collect(),
            ended: text.is_empty() || text.ends_with('\n'),
        }
    }

    /// Écrit les lignes `from..to` (à partir de 0), précédées de `sign` ; rend leur nombre.
    fn write(&self, out: &mut String, sign: char, from: usize, to: usize) -> usize {
        let to = to.min(self.lines.len());
        for index in from..to {
            out.push(sign);
            out.push_str(self.lines[index]);
            out.push('\n');
            if index + 1 == self.lines.len() && !self.ended {
                out.push_str("\\ No newline at end of file\n");
            }
        }
        to.saturating_sub(from)
    }
}

/// Patch d'un seul tenant : toutes les lignes des deux textes, `blocks` (ceux de [`hunks`] ou de
/// `git diff -U0`) y étant les seules différences. Vide s'il n'y a pas de bloc.
pub fn full_patch(old: &str, new: &str, blocks: &[Hunk]) -> String {
    if blocks.is_empty() {
        return String::new();
    }
    let (old, new) = (Side::new(old), Side::new(new));
    let mut body = String::new();
    let (mut kept, mut removed, mut added) = (0, 0, 0);
    // Prochaine ligne de l'ancien texte à écrire.
    let mut next = 0;
    for block in blocks {
        // Une insertion se fait après `old_start`.
        let start = block.old_start as usize - usize::from(block.old_lines > 0 && block.old_start > 0);
        kept += old.write(&mut body, ' ', next, start);
        next = start + block.old_lines as usize;
        removed += old.write(&mut body, '-', start, next);
        let from = (block.new_start as usize).saturating_sub(1);
        let to = from + block.new_lines as usize;
        added += new.write(&mut body, '+', from, to);
    }
    kept += old.write(&mut body, ' ', next, old.lines.len());
    let range = |count: usize| format!("{},{count}", usize::from(count > 0));
    format!(
        "diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -{} +{} @@\n{body}",
        range(kept + removed),
        range(kept + added)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sides(old: &str, new: &str) -> Vec<(u32, u32, u32, u32)> {
        let side = |h: Hunk| (h.old_start, h.old_lines, h.new_start, h.new_lines);
        hunks(old, new).unwrap().into_iter().map(side).collect()
    }

    fn patch(old: &str, new: &str) -> String {
        full_patch(old, new, &hunks(old, new).unwrap())
    }

    #[test]
    fn hunks_have_no_context() {
        assert_eq!(sides("a\nb\nc\n", "a\nB\nc\nd\n"), [(2, 1, 2, 1), (3, 0, 4, 1)]);
        assert_eq!(sides("", "a\nb\n"), [(0, 0, 1, 2)]);
        assert_eq!(sides("a\nb\n", ""), [(1, 2, 0, 0)]);
        assert!(sides("a\n", "a\n").is_empty());
        assert_eq!(unix_lines("a\r\nb\n".into()), "a\nb\n");
    }

    #[test]
    fn the_patch_shows_both_texts_in_full() {
        let header = "diff --git a/f b/f\n--- a/f\n+++ b/f\n";
        assert_eq!(
            patch("a\nb\nc\n", "z\na\nc\nd\n"),
            format!("{header}@@ -1,3 +1,4 @@\n+z\n a\n-b\n c\n+d\n")
        );
        assert_eq!(patch("", "a\n"), format!("{header}@@ -0,0 +1,1 @@\n+a\n"));
        assert_eq!(patch("a\n", ""), format!("{header}@@ -1,1 +0,0 @@\n-a\n"));
        assert_eq!(patch("a\n", "a\n"), "");
        // Saut de ligne final ajouté, puis absent des deux côtés.
        let missing = "\\ No newline at end of file\n";
        assert_eq!(patch("a", "a\n"), format!("{header}@@ -1,1 +1,1 @@\n-a\n{missing}+a\n"));
        assert_eq!(
            patch("a\nb", "A\nb"),
            format!("{header}@@ -1,2 +1,2 @@\n-a\n+A\n b\n{missing}")
        );
    }
}
