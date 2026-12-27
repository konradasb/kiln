//! Tests of the codes and their documentation page.

use crate::page::{HEADING, PAGE};
use crate::*;

#[test]
fn the_page_has_a_section_for_each_code_and_no_others() {
    let headings: Vec<_> = PAGE
        .split(HEADING)
        .skip(1)
        .map(|section| section.lines().next().unwrap())
        .collect();
    let codes: Vec<_> = ErrorCode::ALL.iter().map(ToString::to_string).collect();
    assert_eq!(headings, codes);
    for code in ErrorCode::ALL {
        let title = code.title();
        assert!(
            !title.is_empty() && !title.contains('\n'),
            "{code}: {title:?}"
        );
        assert!(!title.ends_with('.'), "{code}: {title:?}");
        // One paragraph with the causes, and at least one with the solution.
        let paragraphs = code.explanation().split("\n\n").count();
        assert!(paragraphs >= 2, "{code} has {paragraphs} paragraphs");
    }
}

#[test]
fn numbers_go_up_and_none_is_used_twice() {
    let is_sorted = ErrorCode::ALL
        .windows(2)
        .all(|pair| pair[0].number() < pair[1].number());
    assert!(is_sorted);
}

#[test]
fn a_code_is_found_however_it_is_written() {
    for code in ErrorCode::ALL {
        assert_eq!(code.to_string().parse(), Ok(*code));
    }
    for text in ["kiln-e0101", "E0101", "0101"] {
        assert_eq!(text.parse(), Ok(ErrorCode::KvmNotAllowed), "{text}");
    }
    for text in [
        "",
        "KILN-",
        "101",
        "+101",
        "KILN-E0100",
        "KILN-E01010",
        "KVM",
    ] {
        assert!(text.parse::<ErrorCode>().is_err(), "{text}");
    }
}

#[test]
fn the_address_is_that_of_the_heading() {
    let expected = "https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e9901";
    assert_eq!(ErrorCode::Internal.url(), expected);
}
