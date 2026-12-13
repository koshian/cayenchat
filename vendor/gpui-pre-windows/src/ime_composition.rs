//! The clause being converted in an IME composition. Kept free of the `windows`
//! crate so CayenChat's workspace tests can include this file and run its
//! regressions on any OS.

use std::ops::Range;

// `GCS_COMPATTR` values (imm.h).
const ATTR_TARGET_CONVERTED: u8 = 0x01;
const ATTR_TARGET_NOTCONVERTED: u8 = 0x03;

/// The UTF-16 range of the clause the IME is working on, from the
/// `GCS_COMPATTR` attributes (one per UTF-16 unit of the composition string).
/// `None` while no clause is being converted, as during plain typing.
pub(crate) fn target_clause(attrs: &[u8]) -> Option<Range<usize>> {
    let is_target = |attr: &u8| matches!(*attr, ATTR_TARGET_CONVERTED | ATTR_TARGET_NOTCONVERTED);
    let start = attrs.iter().position(is_target)?;
    let len = attrs[start..]
        .iter()
        .take_while(|attr| is_target(attr))
        .count();
    Some(start..start + len)
}

/// Attribute changes can move the target clause without changing the text.
/// Do not treat attributes accompanying a result as a live composition update.
pub(crate) fn should_update_composition(
    has_compstr: bool,
    has_compattr: bool,
    has_resultstr: bool,
) -> bool {
    has_compstr || (has_compattr && !has_resultstr)
}

/// Attribute-only notifications may refresh a live target clause, but must not
/// rebuild the composition when there is no target to display.
pub(crate) fn should_refresh_attribute_only(has_compstr: bool, has_resultstr: bool) -> bool {
    !has_compstr && !has_resultstr
}

/// An attribute-only refresh is safe only for the still-marked composition and
/// a complete attribute vector that identifies a target clause.
pub(crate) fn attribute_only_selection(
    attrs: &[u8],
    composition_len: usize,
    has_marked_text: bool,
    current_caret: Option<usize>,
) -> Option<Range<usize>> {
    if !has_marked_text || attrs.len() != composition_len {
        return None;
    }
    target_clause(attrs).or_else(|| current_caret.map(|caret| caret..caret))
}

#[cfg(test)]
mod tests {
    use super::{
        attribute_only_selection, should_refresh_attribute_only, should_update_composition,
        target_clause,
    };

    #[test]
    fn refreshes_for_attribute_only_changes_but_not_a_result_only_change() {
        assert!(should_update_composition(false, true, false));
        assert!(should_update_composition(true, true, true));
        assert!(!should_update_composition(false, true, true));
        assert!(!should_update_composition(false, false, true));
    }

    #[test]
    fn refreshes_attributes_only_for_an_existing_composition() {
        assert!(should_refresh_attribute_only(false, false));
        assert!(!should_refresh_attribute_only(true, false));
        assert!(!should_refresh_attribute_only(false, true));
    }

    #[test]
    fn attribute_only_refresh_requires_a_live_mark_and_target_clause() {
        let attrs = [2, 2, 1, 1, 2, 2];
        assert_eq!(
            attribute_only_selection(&attrs, 6, true, Some(3)),
            Some(2..4)
        );
        assert_eq!(attribute_only_selection(&attrs, 6, false, Some(3)), None);
        assert_eq!(attribute_only_selection(&attrs, 5, true, Some(3)), None);
        assert_eq!(
            attribute_only_selection(&[0; 6], 6, true, Some(4)),
            Some(4..4)
        );
        assert_eq!(attribute_only_selection(&[0; 6], 6, true, None), None);
    }

    // Attribute runs as recorded from MS-IME and ATOK for CayenChat #1430.
    #[test]
    fn finds_the_clause_being_converted() {
        assert_eq!(target_clause(&[1, 1, 1, 1, 1, 2, 2, 2]), Some(0..5));
        assert_eq!(target_clause(&[2, 2, 2, 2, 2, 1, 1, 1]), Some(5..8));
        assert_eq!(target_clause(&[2, 2, 1, 1, 2, 2]), Some(2..4));
        // A clause whose boundary is being moved.
        assert_eq!(target_clause(&[3, 3, 3, 0]), Some(0..3));
        assert_eq!(target_clause(&[1, 1, 1]), Some(0..3));
    }

    #[test]
    fn no_clause_while_typing_or_without_attributes() {
        assert_eq!(target_clause(&[]), None);
        assert_eq!(target_clause(&[0, 0, 0]), None);
        assert_eq!(target_clause(&[2, 2, 2]), None);
    }
}
