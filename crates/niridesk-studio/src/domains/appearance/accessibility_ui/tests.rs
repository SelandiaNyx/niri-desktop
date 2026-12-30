//! Detached native controls. Presets and switches must only fill a draft.
//! Only an explicit review can emit a request to the supplied test callback.

use super::*;
use std::cell::RefCell;

fn named_buttons(root: &gtk4::Widget, text: &str, result: &mut Vec<gtk4::Button>) {
    if let Some(button) = root.downcast_ref::<gtk4::Button>()
        && button.label().as_deref() == Some(text)
    {
        result.push(button.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        named_buttons(&widget, text, result);
        child = widget.next_sibling();
    }
}

#[test]
fn appearance_object_presets_only_fill_drafts_and_keep_each_review_independent() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let received = Rc::new(RefCell::new(Vec::new()));
            let sink = received.clone();
            let callback: ReviewAction = Rc::new(move |_, draft| sink.borrow_mut().push(draft));
            let status = gtk4::Label::new(None);
            let read_only = controls(&status, callback.clone(), loc, true);
            assert!(!read_only.is_sensitive());
            let widget = controls(&status, callback, loc, false);
            let mut presets = Vec::new();
            named_buttons(
                widget.upcast_ref(),
                tr(loc, "高对比", "Contrast"),
                &mut presets,
            );
            assert_eq!(presets.len(), 1);
            presets[0].emit_clicked();
            assert!(received.borrow().is_empty());
            let mut reviews = Vec::new();
            named_buttons(widget.upcast_ref(), tr(loc, "预览", "Review"), &mut reviews);
            assert_eq!(reviews.len(), 5);
            for button in &reviews {
                button.emit_clicked();
            }
            let values = received.borrow();
            assert_eq!(values.len(), 5);
            for (draft, (key, value)) in values.iter().zip([
                (Key::Contrast, Value::Flag(true)),
                (Key::Reduced, Value::Name("reduce".to_owned())),
                (Key::Animations, Value::Flag(false)),
                (Key::Size, Value::Size(48)),
                (Key::TextScale, Value::Scale(1.25_f64.to_bits())),
            ]) {
                assert_eq!(draft.key, key);
                assert_eq!(draft.value.as_ref(), Some(&value));
            }
            let width = widget.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("APPEARANCE_A11Y_GTK_COMPLETED {loc:?} {width}");
            assert!(width <= 660, "{width}");
        }
    });
}
