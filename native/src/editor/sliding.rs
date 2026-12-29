//! Marques d'un texte, triées par position, que chaque frappe déplace sans les parcourir toutes.
//!
//! Une insertion pousse tout ce qui la suit. Plutôt que de réécrire chaque position, la liste
//! retient un décalage commun à partir d'un pivot ; une frappe ne touche que les marques entre
//! l'ancien pivot et le nouveau, donc presque aucune quand on écrit au même endroit.

use std::ops::Range;

/// Marque qui a une place dans le texte (ligne ou octet).
pub(super) trait Slide: Clone {
    fn at(&self) -> usize;
    /// Déplace la marque entière.
    fn slide(&mut self, by: isize);
}

pub(super) struct Sliding<T> {
    items: Vec<T>,
    /// À partir de ce rang, `by` reste à ajouter. Les valeurs gardées entre-temps peuvent sortir de
    /// leur domaine : elles sont calculées modulo, et justes une fois le décalage ajouté.
    pivot: usize,
    by: isize,
}

impl<T> Default for Sliding<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            pivot: 0,
            by: 0,
        }
    }
}

impl<T: Slide> Sliding<T> {
    pub fn new(mut items: Vec<T>) -> Self {
        items.sort_by_key(T::at);
        Self {
            pivot: items.len(),
            items,
            by: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Nombre de marques placées avant `at`.
    pub fn before(&self, at: usize) -> usize {
        let (settled, sliding) = self.items.split_at(self.pivot);
        // Les marques qui glissent sont toutes après les autres.
        // La place actuelle se calcule dans le domaine de la marque (`slide`), pas en `usize` :
        // une valeur gardée modulo 2^32 ne reviendrait pas dans son domaine.
        let now = |item: &T| {
            let mut item = item.clone();
            item.slide(self.by);
            item.at()
        };
        match sliding.first() {
            Some(first) if now(first) < at => {
                let sliding = sliding.partition_point(|item| now(item) < at);
                self.pivot + sliding
            }
            _ => settled.partition_point(|item| item.at() < at),
        }
    }

    /// Marques de ces rangs, à leur place actuelle.
    pub fn get(&self, ranks: Range<usize>) -> impl Iterator<Item = T> + '_ {
        let ranks = ranks.start.min(self.len())..ranks.end.min(self.len());
        ranks.map(|rank| {
            let mut item = self.items[rank].clone();
            if rank >= self.pivot {
                item.slide(self.by);
            }
            item
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
        self.get(0..self.len())
    }

    /// Pousse de `by` les marques à partir du rang `from`.
    pub fn push_from(&mut self, from: usize, by: isize) {
        let from = from.min(self.items.len());
        if from > self.pivot {
            for item in &mut self.items[self.pivot..from] {
                item.slide(self.by);
            }
        } else {
            for item in &mut self.items[from..self.pivot] {
                item.slide(-self.by);
            }
        }
        self.pivot = from;
        self.by += by;
    }

    /// Change une à une les marques de ces rangs, qui restent triées. Ils précèdent celui du dernier
    /// [`Self::push_from`].
    pub fn change(&mut self, ranks: Range<usize>, change: impl FnMut(&mut T)) {
        debug_assert!(ranks.end <= self.pivot);
        self.items[ranks].iter_mut().for_each(change);
    }

    /// Ne garde qu'une marque de celles de ces rangs qui sont devenues égales à leur voisine.
    /// Même condition que [`Self::change`].
    pub fn merge(&mut self, ranks: Range<usize>)
    where
        T: PartialEq,
    {
        debug_assert!(ranks.end <= self.pivot);
        for rank in ranks.skip(1).rev() {
            if self.items[rank] == self.items[rank - 1] {
                self.items.remove(rank);
                self.pivot -= 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Slide for usize {
        fn at(&self) -> usize {
            *self
        }

        fn slide(&mut self, by: isize) {
            *self = self.wrapping_add_signed(by);
        }
    }

    /// Compare à une liste ordinaire, sur des poussées dans le désordre.
    #[test]
    fn marks_slide_like_a_plain_list() {
        let mut plain: Vec<usize> = (0..50).map(|i| i * 10).collect();
        let mut sliding = Sliding::new(plain.clone());
        let mut seed = 7_usize;
        for _ in 0..2_000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) % 2_147_483_648;
            let from = seed / 7 % (plain.len() + 1);
            // Vers la gauche, sans dépasser la marque d'avant.
            let room = match from {
                0 => plain[0],
                from if from < plain.len() => plain[from] - plain[from - 1],
                _ => 0,
            };
            let by = match seed / 1_000 % 2 {
                0 => (seed / 3 % 9) as isize,
                _ => -((seed / 3 % (room + 1)) as isize),
            };
            plain[from..].iter_mut().for_each(|at| at.slide(by));
            sliding.push_from(from, by);
            assert_eq!(sliding.iter().collect::<Vec<_>>(), plain);
            let at = seed / 11 % 700;
            assert_eq!(sliding.before(at), plain.partition_point(|p| *p < at));
        }
    }

    #[test]
    fn equal_neighbours_become_one() {
        let mut sliding = Sliding::new(vec![1_usize, 2, 3, 4, 9]);
        sliding.push_from(4, 5);
        sliding.change(1..4, |at| *at = 2);
        sliding.merge(1..4);
        assert_eq!(sliding.iter().collect::<Vec<_>>(), [1, 2, 14]);
    }

    /// Marque sur 32 bits, comme les lignes de la marge.
    #[derive(Clone, Debug, PartialEq)]
    struct Line(u32);

    impl Slide for Line {
        fn at(&self) -> usize {
            self.0 as usize
        }

        fn slide(&mut self, by: isize) {
            self.0 = self.0.wrapping_add_signed(by as i32);
        }
    }

    /// Lignes 2, 3 et 50 ; dix lignes insérées vers la ligne 30, puis une en tête : les marques
    /// gardées modulo 2^32 retrouvent leur place.
    #[test]
    fn narrow_marks_keep_their_place_after_a_push_above() {
        let mut sliding = Sliding::new(vec![Line(2), Line(3), Line(50)]);
        sliding.push_from(2, 10);
        sliding.push_from(0, 1);
        let lines: Vec<u32> = sliding.iter().map(|line| line.0).collect();
        assert_eq!(lines, [3, 4, 61]);
        assert_eq!(sliding.before(4), 1);
        assert_eq!(sliding.before(5), 2);
        assert_eq!(sliding.before(61), 2);
        assert_eq!(sliding.before(62), 3);
    }
}
