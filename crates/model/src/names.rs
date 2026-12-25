// SPDX-License-Identifier: MPL-2.0
//! Nicknames and channel names compared the way their network compares them.
//! A backend describes that as a [`NameRule`]; nicknames and channel names
//! both follow it, so two names the server keeps apart never share a
//! conversation or a user.

/// How names fold for comparison and keys. The default compares them exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct NameRule {
    /// ASCII letters compare without case.
    ascii_caseless: bool,
    /// Further characters that fold to another one.
    pairs: &'static [(char, char)],
}

impl NameRule {
    /// Every character counts: names differing in case are different.
    pub const EXACT: Self = Self {
        ascii_caseless: false,
        pairs: &[],
    };

    /// ASCII letters compare without case, and the first character of each
    /// pair folds to the second. Both are ASCII punctuation, so folding never
    /// changes a name's UTF-8 length.
    pub const fn ascii_caseless(pairs: &'static [(char, char)]) -> Self {
        let mut index = 0;
        while index < pairs.len() {
            let (from, to) = pairs[index];
            assert!(from.is_ascii_punctuation() && to.is_ascii_punctuation());
            index += 1;
        }
        Self {
            ascii_caseless: true,
            pairs,
        }
    }

    /// `ch` in its folded form. The UTF-8 length never changes.
    #[inline]
    pub fn fold_char(self, ch: char) -> char {
        if !self.ascii_caseless {
            return ch;
        }
        // Letters and other scripts, nearly every character, skip the pairs.
        if ch.is_ascii_punctuation()
            && let Some(&(_, to)) = self.pairs.iter().find(|(from, _)| *from == ch)
        {
            return to;
        }
        ch.to_ascii_lowercase()
    }

    fn folded_chars(self, name: &str) -> impl Iterator<Item = char> + '_ {
        name.chars().map(move |ch| self.fold_char(ch))
    }

    /// `name` folded for use as a key. Byte offsets stay valid in the
    /// original.
    pub fn fold(self, name: &str) -> String {
        let mut folded = String::with_capacity(name.len());
        folded.extend(self.folded_chars(name));
        folded
    }

    /// Whether two names are the same under this rule, without allocating.
    pub fn same(self, left: &str, right: &str) -> bool {
        left.len() == right.len() && self.folded_chars(left).eq(self.folded_chars(right))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exact_rule_folds_nothing() {
        assert_eq!(NameRule::default(), NameRule::EXACT);
        assert!(!NameRule::EXACT.same("#Room", "#room"));
        assert!(NameRule::EXACT.same("#Room", "#Room"));
        assert_eq!(NameRule::EXACT.fold("#Room[~"), "#Room[~");
    }

    #[test]
    fn a_caseless_rule_folds_ascii_letters_and_its_pairs_only() {
        let rule = NameRule::ascii_caseless(&[('[', '{')]);
        assert!(rule.same("#Foo[", "#fOO{"));
        assert!(!rule.same("#foo]", "#foo}"));
        // Other scripts compare exactly, and lengths never change.
        assert!(!rule.same("#Ä", "#ä"));
        assert!(!rule.same("#a", "#ab"));
        assert_eq!(rule.fold("#Ä日本").len(), "#Ä日本".len());
    }
}
