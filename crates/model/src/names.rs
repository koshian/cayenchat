// SPDX-License-Identifier: MPL-2.0
//! Nicknames and channel names compared the way IRC servers compare them.
//! The case mapping a server uses is advertised as `CASEMAPPING` in
//! RPL_ISUPPORT; RFC 1459 applies until it says otherwise. Nicknames and
//! channel names both follow the network's [`CaseMapping`]
//! ([`CaseMapping::fold`], [`CaseMapping::same`]) so two names the server keeps
//! apart never share a conversation or a user.

/// Whether `ch` can be the rank symbol a server puts before a member's
/// nickname (`PREFIX`): ASCII punctuation no nickname starts with. `#` is
/// left to channel names.
pub fn is_rank_symbol(ch: char) -> bool {
    ch.is_ascii_punctuation()
        && !matches!(
            ch,
            '[' | ']' | '\\' | '`' | '_' | '^' | '{' | '|' | '}' | '-' | ',' | ':' | '#'
        )
}

/// The nickname of a member list entry (`@alice`), without its rank symbols.
pub fn without_rank(entry: &str) -> &str {
    entry.trim_start_matches(is_rank_symbol)
}

/// Whether a member list entry is listed with the operators: it has a rank
/// symbol other than voice (`+`).
pub fn is_privileged_entry(entry: &str) -> bool {
    entry
        .chars()
        .next()
        .is_some_and(|ch| is_rank_symbol(ch) && ch != '+')
}

/// How a server folds names for comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CaseMapping {
    /// ASCII letters only (`CASEMAPPING=ascii`). Also the safe choice for a
    /// mapping we do not know (for example `rfc7613`): it merges the fewest
    /// names.
    Ascii,
    /// ASCII letters, and `[]\` as the uppercase forms of `{}|`.
    Rfc1459Strict,
    /// `Rfc1459Strict` plus `~` as the uppercase form of `^`. The default
    /// when a server advertises nothing.
    #[default]
    Rfc1459,
}

impl CaseMapping {
    /// The mapping named by a `CASEMAPPING` value (case-insensitive).
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("rfc1459") {
            Self::Rfc1459
        } else if value.eq_ignore_ascii_case("rfc1459-strict") {
            Self::Rfc1459Strict
        } else {
            Self::Ascii
        }
    }

    /// `ch` in its folded (lowercase) form. The UTF-8 length never changes.
    pub fn fold_char(self, ch: char) -> char {
        match (self, ch) {
            (Self::Ascii, ch) => ch.to_ascii_lowercase(),
            (_, '[') => '{',
            (_, ']') => '}',
            (_, '\\') => '|',
            (Self::Rfc1459, '~') => '^',
            (_, ch) => ch.to_ascii_lowercase(),
        }
    }

    /// `name` folded for use as a key. Byte offsets stay valid in the
    /// original.
    pub fn fold(self, name: &str) -> String {
        name.chars().map(|ch| self.fold_char(ch)).collect()
    }

    /// Whether two names are the same under this mapping, without
    /// allocating.
    pub fn same(self, left: &str, right: &str) -> bool {
        left.len() == right.len()
            && left
                .chars()
                .map(|ch| self.fold_char(ch))
                .eq(right.chars().map(|ch| self.fold_char(ch)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc1459_pairs_and_ascii_letters_fold_and_nothing_else() {
        assert!(CaseMapping::Rfc1459.same("#Foo[1]\\~", "#foo{1}|^"));
        assert_eq!(CaseMapping::Rfc1459.fold("#Foo[1]\\~"), "#foo{1}|^");
        // Only ASCII letters change case; other scripts compare exactly.
        assert!(!CaseMapping::Rfc1459.same("#Ä", "#ä"));
        assert!(CaseMapping::Rfc1459.same("#日本語", "#日本語"));
        assert!(!CaseMapping::Rfc1459.same("#a", "#ab"));
        assert_eq!(CaseMapping::Rfc1459.fold("#Ä日本").len(), "#Ä日本".len());
    }

    #[test]
    fn each_mapping_merges_only_its_own_pairs() {
        use CaseMapping::*;
        assert!(Ascii.same("#Foo", "#fOO"));
        assert!(!Ascii.same("#foo[1]", "#foo{1}"));
        assert!(!Ascii.same("#foo~", "#foo^"));
        assert!(Rfc1459Strict.same("#foo[1]\\", "#foo{1}|"));
        assert!(!Rfc1459Strict.same("#foo~", "#foo^"));
        assert!(Rfc1459.same("#foo~", "#foo^"));
        assert_eq!(Ascii.fold("#A[~"), "#a[~");
        assert_eq!(Rfc1459Strict.fold("#A[~"), "#a{~");
        assert_eq!(CaseMapping::default(), Rfc1459);
    }

    #[test]
    fn casemapping_values_parse_and_unknown_ones_merge_least() {
        assert_eq!(CaseMapping::parse("rfc1459"), CaseMapping::Rfc1459);
        assert_eq!(
            CaseMapping::parse("RFC1459-Strict"),
            CaseMapping::Rfc1459Strict
        );
        assert_eq!(CaseMapping::parse("ascii"), CaseMapping::Ascii);
        assert_eq!(CaseMapping::parse("rfc7613"), CaseMapping::Ascii);
    }
}
