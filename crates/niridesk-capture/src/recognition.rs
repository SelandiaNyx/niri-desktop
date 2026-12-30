//! One region selection may produce two plain-text results. Publish at most one
//! clipboard offer after both recognizers finish and all requested saves succeed.
//! The explicit PNG request and the opt-out both suppress this automatic offer.

use crate::output::copy_text_to_clipboard;

pub(crate) fn copy_results(ocr: Option<&str>, code: Option<&str>, enabled: bool) -> (bool, bool) {
    transfer(ocr, code, enabled, |text| {
        copy_text_to_clipboard(text).is_ok()
    })
}

fn transfer(
    ocr: Option<&str>,
    code: Option<&str>,
    enabled: bool,
    publish: impl FnOnce(&str) -> bool,
) -> (bool, bool) {
    if !enabled {
        return (false, false);
    }
    let ocr = ocr.filter(|s| !s.trim().is_empty());
    let code = code.filter(|s| !s.is_empty());
    let copied = match (ocr, code) {
        (Some(text), Some(payload)) => publish(&format!("{text}\n{payload}")),
        (Some(text), None) | (None, Some(text)) => publish(text),
        (None, None) => false,
    };
    (copied && ocr.is_some(), copied && code.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_results_share_one_plain_text_offer_with_one_receipt() {
        let qr = "<i>https://example.invalid/?a=&b</i>";
        assert_eq!(
            transfer(Some("一\n二"), Some(qr), true, |s| {
                assert_eq!(s, format!("一\n二\n{qr}"));
                true
            }),
            (true, true)
        );
        assert_eq!(
            transfer(Some("A"), Some(qr), true, |_| false),
            (false, false)
        );
        assert_eq!(transfer(Some("A"), None, true, |s| s == "A"), (true, false));
        assert_eq!(
            transfer(Some(""), Some(qr), true, |s| s == qr),
            (false, true)
        );
    }

    #[test]
    fn disabled_or_empty_does_not_touch_clipboard() {
        assert_eq!(
            transfer(Some("A"), Some("B"), false, |_| panic!()),
            (false, false)
        );
        assert_eq!(
            transfer(Some(" \n"), None, true, |_| panic!()),
            (false, false)
        );
    }
}
