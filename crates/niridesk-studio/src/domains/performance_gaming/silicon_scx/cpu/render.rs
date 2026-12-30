//! Offer one shared policy at a time, and keep machine-wide boost in its
//! own disclosure. All display data is immutable for the current review.
//! No implicit first choice for a multi-policy machine, and no bulk mode.

use super::{review::Change, *};

impl Panel {
    pub(super) fn show(
        self: &Rc<Self>,
        page: Result<Page, Issue>,
        outcome: Option<Result<bool, Issue>>,
        focus: Option<u32>,
    ) {
        self.invalidate();
        let loc = self.loc;
        let summary = match outcome {
            Some(Ok(true)) => tr(
                loc,
                "已撤销并核实当前值。",
                "Undo verified against the current value.",
            ),
            Some(Ok(false)) => tr(
                loc,
                "更改已生效，已核实当前值。",
                "Change applied and verified.",
            ),
            Some(Err(issue)) => copy::problem(loc, issue),
            None => "",
        };
        let page = match page {
            Ok(page) => Rc::new(page),
            Err(issue) => {
                let problem = copy::problem(loc, issue);
                if summary.is_empty() || summary == problem {
                    self.tell(problem);
                } else {
                    self.tell(&format!("{summary}\n{problem}"));
                }
                return;
            }
        };
        self.tell(summary);
        self.rows.set_visible(true);
        if page.settings.partial {
            self.rows.append(&caption(tr(
                loc,
                "部分处理器组信息不完整。当前只能查看。",
                "Some group information is incomplete. All controls are read-only.",
            )));
        }
        if !page.settings.offline_policies.is_empty() {
            let heading = tr(loc, "完全离线的处理器组", "Groups entirely offline");
            let offline = gtk4::Expander::new(Some(heading));
            let policy = tr(loc, "策略", "Policy");
            let lines = page
                .settings
                .offline_policies
                .iter()
                .map(|(id, cpus)| format!("{policy} {id} · {}", copy::members(cpus.clone())))
                .collect::<Vec<_>>()
                .join("\n");
            offline.set_child(Some(&caption(&lines)));
            self.rows.append(&offline);
        }
        if !page.settings.policies.is_empty() {
            self.groups(page.clone(), focus);
        }
        if !page.settings.global.is_empty() {
            let global =
                gtk4::Expander::new(Some(tr(loc, "整机加速设置", "Machine-wide boost settings")));
            let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            let scope = copy::scope(loc, None, &page.settings);
            body.append(&caption(&scope));
            for field in &page.settings.global {
                self.field(&body, &page, field, &scope, false);
            }
            global.set_child(Some(&body));
            self.rows.append(&global);
        }
        let details =
            gtk4::Expander::new(Some(tr(loc, "读取和更改范围", "What is read and changed")));
        details.set_child(Some(&caption(&format!(
            "{}\n{}",
            copy::coverage(loc),
            copy::lifetime(loc)
        ))));
        self.rows.append(&details);
    }

    fn groups(self: &Rc<Self>, page: Rc<Page>, focus: Option<u32>) {
        let loc = self.loc;
        let groups = &page.settings.policies;
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        if let [row] = groups.as_slice() {
            self.group(&body, &page, row);
        } else {
            let prompt = tr(loc, "选择处理器组", "Choose a processor group");
            let labels = std::iter::once(prompt.to_string())
                .chain(groups.iter().map(|p| copy::group(loc, p)))
                .collect::<Vec<_>>();
            let picker = gtk4::DropDown::from_strings(
                &labels.iter().map(String::as_str).collect::<Vec<_>>(),
            );
            picker.update_property(&[gtk4::accessible::Property::Label(prompt)]);
            set_pointer(&picker);
            self.rows.append(&picker);
            let selected = groups.iter().position(|p| Some(p.id) == focus);
            let weak = Rc::downgrade(self);
            let target = body.downgrade();
            let epoch = self.epoch.get();
            picker.connect_selected_notify(move |picker| {
                let Some(owner) = weak.upgrade().filter(|p| p.epoch.get() == epoch) else {
                    return;
                };
                let Some(body) = target.upgrade() else { return };
                clear_box_children(&body);
                if let Some(pos) = picker.selected().checked_sub(1)
                    && let Some(row) = page.settings.policies.get(pos as usize)
                {
                    owner.group(&body, &page, row);
                }
            });
            if let Some(index) = selected {
                picker.set_selected(index as u32 + 1);
            }
        }
        self.rows.append(&body);
    }

    fn group(self: &Rc<Self>, body: &gtk4::Box, page: &Page, row: &Policy) {
        let scope = copy::scope(self.loc, Some(row), &page.settings);
        let members = caption(&scope);
        members.add_css_class("nd-user-content");
        body.append(&members);
        for field in std::iter::once(&row.governor)
            .chain(&row.preference)
            .chain(&row.boost)
        {
            self.field(
                body,
                page,
                field,
                &scope,
                row.preference.is_some() && cpu_power::active_scaling(&row.driver),
            );
        }
    }

    fn field(
        self: &Rc<Self>,
        body: &gtk4::Box,
        page: &Page,
        field: &Control,
        scope: &str,
        epp: bool,
    ) {
        let loc = self.loc;
        let title = copy::title(loc, field.key);
        let before = copy::value(loc, field.key, field.current.as_deref(), epp);
        let row = build_list_row(None, title, Some(&before), false);
        if let Some(sub) = &row.subtitle {
            wrap(sub);
            sub.add_css_class("nd-user-content");
        }
        body.append(&row.root);
        if self.rt.read_only_mode {
            return;
        }
        let grant = match page.access.get(&field.key) {
            Some(Ok(grant)) => grant,
            denied => {
                let issue = denied
                    .and_then(|r| r.as_ref().err())
                    .copied()
                    .unwrap_or(Issue::Unavailable);
                body.append(&caption(copy::problem(loc, issue)));
                return;
            }
        };
        let offers = field
            .choices
            .iter()
            .cloned()
            .map(Selection::Preset)
            .chain([Selection::Undo])
            .filter_map(|item| {
                let next = grant.proposed(field, &item)?;
                let after = copy::value(loc, field.key, Some(&next), epp);
                Some(Change {
                    grant: grant.clone(),
                    item,
                    key: field.key,
                    scope: scope.to_owned(),
                    before: before.clone(),
                    after,
                })
            })
            .collect::<Vec<_>>();
        if offers.is_empty() {
            return;
        }
        let prompt = tr(loc, "选择更改", "Choose a change");
        let labels = std::iter::once(prompt)
            .chain(offers.iter().map(|change| {
                if change.item == Selection::Undo {
                    tr(loc, "撤销上次更改", "Undo last change")
                } else {
                    change.after.as_str()
                }
            }))
            .collect::<Vec<_>>();
        let picker = gtk4::DropDown::from_strings(&labels);
        picker.add_css_class("nd-user-content");
        picker.update_property(&[gtk4::accessible::Property::Label(title)]);
        set_pointer(&picker);
        let preview = make_pill_button(tr(loc, "审阅", "Review"), false);
        preview.set_sensitive(false);
        row.trailing.append(&picker);
        row.trailing.append(&preview);
        let button = preview.downgrade();
        let count = offers.len();
        picker.connect_selected_notify(move |picker| {
            if let Some(preview) = button.upgrade() {
                preview.set_sensitive((1..=count).contains(&(picker.selected() as usize)));
            }
        });
        let weak = Rc::downgrade(self);
        let chosen = picker.downgrade();
        let epoch = self.epoch.get();
        let ui = self.coord.generation();
        preview.connect_clicked(move |button| {
            if let Some(owner) = weak
                .upgrade()
                .filter(|p| p.epoch.get() == epoch && p.coord.generation() == ui)
                && let Some(selected) = chosen.upgrade().and_then(|p| p.selected().checked_sub(1))
                && let Some(change) = offers.get(selected as usize)
            {
                owner.confirm(button, change.clone());
            }
        });
    }
}

impl Grant {
    fn proposed(&self, _field: &Control, item: &Selection) -> Option<String> {
        match self {
            Self::Verified(action) => action.proposed(item),
            #[cfg(test)]
            Self::Demo => match item {
                Selection::Preset(next)
                    if _field.current.as_ref() != Some(next) && _field.key.selectable(next) =>
                {
                    Some(next.clone())
                }
                Selection::Undo => _field
                    .choices
                    .iter()
                    .find(|v| Some(*v) != _field.current.as_ref())
                    .cloned(),
                _ => None,
            },
        }
    }
}
