//! Custom hwmon drivers stay visible by chip name. Each read is confined
//! to one verified sensor and a single user decision. Refresh invalidates
//! both the dialog and its callback. Disk health has a separate entry.

use super::*;
use crate::domains::{build_disclosure, build_list_row};
use libadwaita::prelude::*;
use niridesk_sys::hardware_control::SensorQuery;

fn confirm(loc: UiLocale, target: &str) -> libadwaita::AlertDialog {
    let dialog=libadwaita::AlertDialog::builder()
        .heading(tr(loc,"读取这个传感器？","Read this sensor?"))
        .body(tr(loc,"无法确定这个传感器属于哪类设备。读取可能会唤醒磁盘或其他硬件。只读取这一个传感器，不会定时采样。",
            "This sensor's device type is unknown. Reading it may wake a drive or other hardware. Only this sensor will be checked, once."))
        .build();
    let name = gtk4::Label::new(Some(target));
    name.add_css_class("nd-user-content");
    name.set_wrap(true);
    name.set_wrap_mode(pango::WrapMode::Char);
    name.set_max_width_chars(40);
    dialog.set_extra_child(Some(&name));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("read", tr(loc, "读取一次", "Read once"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

fn summary(loc: UiLocale, values: &[HwmonSensorReading]) -> String {
    values
        .iter()
        .filter_map(|sensor| {
            let label = crate::domains::sanitize::sanitize_single_line(&sensor.label, 64);
            if let Some(c) = sensor.temp_c {
                return Some(format!("{label} {c:.1}°C"));
            }
            sensor
                .fan_rpm
                .map(|rpm| format!("{label} {rpm} {}", tr(loc, "转/分", "RPM")))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[derive(Clone)]
pub(super) struct Panel {
    pub rt: StudioRuntime,
    pub coord: DomainCoordinator,
    pub loc: UiLocale,
    pub generation: Rc<Cell<u64>>,
}

impl Panel {
    fn bind(&self, button: &gtk4::Button, label: &gtk4::Label, query: SensorQuery) {
        let loc = self.loc;
        let ticket = self.generation.get();
        let label = label.downgrade();
        let panel = self.clone();
        button.connect_clicked(move |button| {
            if panel.rt.read_only_mode
                || panel.generation.get() != ticket
                || !button.is_mapped()
                || !button.is_sensitive()
            {
                return;
            }
            let Some(window) = button
                .root()
                .and_then(|r| r.downcast::<gtk4::Window>().ok())
            else {
                return;
            };
            button.set_sensitive(false);
            let button = button.downgrade();
            let query = query.clone();
            let panel = panel.clone();
            let label = label.clone();
            confirm(loc, &query.title()).choose(
                Some(&window),
                gtk4::gio::Cancellable::NONE,
                move |answer| {
                    let Some(btn) = button.upgrade() else {
                        return;
                    };
                    if panel.generation.get() != ticket {
                        return;
                    }
                    if answer != "read" || !btn.is_mapped() || panel.rt.read_only_mode {
                        btn.set_sensitive(true);
                        return;
                    }
                    let current = panel.generation.clone();
                    panel
                        .coord
                        .spawn_scoped(&panel.rt, query.read(), move |values| {
                            let (Some(btn), Some(label)) = (button.upgrade(), label.upgrade())
                            else {
                                return;
                            };
                            if current.get() != ticket {
                                return;
                            }
                            let note = if let Some(data) = values {
                                btn.set_sensitive(true);
                                summary(loc, &data)
                            } else {
                                tr(
                                    loc,
                                    "设备已变更、正在休眠或没有读数。请刷新列表。",
                                    "Device changed, asleep or missing readings. Refresh the list.",
                                )
                                .to_string()
                            };
                            label.set_text(&note);
                            label.set_tooltip_text(Some(&note));
                        });
                },
            );
        });
    }

    pub fn populate(&self, area: &gtk4::Box, queries: Vec<SensorQuery>) {
        if queries.is_empty() {
            return;
        }
        let list = build_list();
        let loc = self.loc;
        for query in queries {
            let row = build_list_row(
                None,
                &query.title(),
                Some(tr(loc, "尚未读取", "Not checked")),
                false,
            );
            row.title.add_css_class("nd-user-content");
            let Some(label) = row.subtitle else {
                continue;
            };
            label.add_css_class("nd-user-content");
            let button = make_pill_button(tr(loc, "读取一次", "Read once"), false);
            button.set_sensitive(!self.rt.read_only_mode);
            self.bind(&button, &label, query);
            row.trailing.append(&button);
            list.append(&row.root);
        }
        area.append(&build_disclosure(
            tr(loc, "其他传感器，按需读取", "Other sensors on demand"),
            None,
            false,
            &list,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_sensor_decision_marks_device_text_and_cancels_by_default() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let dialog = confirm(loc, "Example · hwmon4");
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response().as_str(), "cancel");
                assert!(dialog.body().contains(tr(loc, "唤醒", "wake")));
                assert!(
                    dialog
                        .extra_child()
                        .unwrap()
                        .has_css_class("nd-user-content")
                );
                assert_eq!(
                    niridesk_design::validate_single_language_copy(loc, &dialog.body()),
                    Ok(())
                );
            }
        });
    }
}
