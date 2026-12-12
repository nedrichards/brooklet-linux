use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

use adw::{gio, prelude::*};
use brooklet::model::{DeliveryState, Entry};

use super::entry_object::EntryObject;

#[derive(Clone)]
pub struct InboxModel {
    pub store: gio::ListStore,
    pub selection: gtk::SingleSelection,
    pub pager: Rc<RefCell<Option<Rc<super::paging::PagedList>>>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct InboxChanges {
    pub added: usize,
    pub updated: usize,
}

impl InboxChanges {
    pub fn between(
        before: &[Entry],
        after: &[Entry],
        arrivals: &std::collections::HashSet<i64>,
    ) -> Self {
        let previous = before
            .iter()
            .map(|entry| (entry.id, entry))
            .collect::<HashMap<_, _>>();
        Self {
            added: after
                .iter()
                .filter(|entry| arrivals.contains(&entry.id) && !previous.contains_key(&entry.id))
                .count(),
            updated: after
                .iter()
                .filter(|entry| previous.get(&entry.id).is_some_and(|old| *old != *entry))
                .count(),
        }
    }

    pub fn toast_message(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.added > 0 {
            parts.push(format!(
                "{} new article{}",
                self.added,
                if self.added == 1 { "" } else { "s" }
            ));
        }
        if self.updated > 0 {
            parts.push(format!("{} updated", self.updated));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" · "))
        }
    }
}

pub fn configure(list: &gtk::ListView, open_id: Rc<Cell<Option<i64>>>) -> InboxModel {
    configure_with_action(list, true, open_id)
}

pub fn configure_with_action(
    list: &gtk::ListView,
    mark_read_action: bool,
    open_id: Rc<Cell<Option<i64>>>,
) -> InboxModel {
    let store = gio::ListStore::new::<EntryObject>();
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    selection.set_autoselect(false);
    selection.set_can_unselect(true);
    list.set_model(Some(&selection));
    list.add_css_class("article-list");
    // GTK's single-click mode also selects rows on hover. Keep the keyboard
    // cursor stable while the pointer moves over the list.
    list.set_single_click_activate(false);

    let factory = gtk::SignalListItemFactory::new();
    let list_weak = list.downgrade();
    let marker = open_id.clone();
    factory.connect_setup(move |_, item| {
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("factory item must be a GtkListItem");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.add_css_class("article-row");
        let focus = gtk::EventControllerFocus::new();
        let focus_item = item.downgrade();
        let focus_list = list_weak.clone();
        focus.connect_enter(move |_| {
            let (Some(item), Some(list)) = (focus_item.upgrade(), focus_list.upgrade()) else {
                return;
            };
            if item.position() != gtk::INVALID_LIST_POSITION
                && let Some(selection) = list.model().and_downcast::<gtk::SingleSelection>()
            {
                selection.set_selected(item.position());
            }
        });
        row.add_controller(focus);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.set_hexpand(true);
        let touch = gtk::GestureClick::builder().touch_only(true).build();
        touch.set_propagation_phase(gtk::PropagationPhase::Capture);
        touch.connect_pressed(|gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        let touch_item = item.downgrade();
        let touch_list = list_weak.clone();
        touch.connect_released(move |_, presses, _, _| {
            let (Some(item), Some(list)) = (touch_item.upgrade(), touch_list.upgrade()) else {
                return;
            };
            let position = item.position();
            if presses == 1 && position != gtk::INVALID_LIST_POSITION {
                list.emit_by_name::<()>("activate", &[&position]);
            }
        });
        content.add_controller(touch);

        // GTK's row double-click handler grabs row focus after emitting
        // activate. Opening the reader transfers focus away from the list;
        // grabbing it back can scroll the inbox to its old keyboard cursor.
        // Claim the double click here before it bubbles to that handler.
        let double_click = gtk::GestureClick::builder().button(1).build();
        let click_item = item.downgrade();
        let click_list = list_weak.clone();
        double_click.connect_pressed(move |gesture, presses, _, _| {
            if presses != 2 {
                return;
            }
            let (Some(item), Some(list)) = (click_item.upgrade(), click_list.upgrade()) else {
                return;
            };
            let position = item.position();
            if position != gtk::INVALID_LIST_POSITION {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                list.emit_by_name::<()>("activate", &[&position]);
            }
        });
        content.add_controller(double_click);

        let title = gtk::Label::new(None);
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title.set_lines(2);
        // A line limit only constrains wrapped labels with ellipsization.
        // Bound shaping/layout for long titles, including search results.
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.add_css_class("article-title");
        title.set_has_tooltip(true);
        title.connect_query_tooltip(|title, _, _, _, tooltip| {
            if !title.layout().is_ellipsized() {
                return false;
            }
            tooltip.set_text(Some(&title.text()));
            true
        });
        content.append(&title);

        let metadata = gtk::Label::new(None);
        metadata.set_xalign(0.0);
        metadata.set_ellipsize(gtk::pango::EllipsizeMode::End);
        metadata.add_css_class("dim-label");
        metadata.add_css_class("caption");
        content.append(&metadata);
        let read_toggle = gtk::Button::builder()
            .icon_name("mail-read-symbolic")
            .tooltip_text("Mark Read")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "circular"])
            .build();
        read_toggle.set_action_target_value(Some(&0_i64.to_variant()));
        read_toggle.set_action_name(Some("win.mark-read"));
        read_toggle.update_property(&[gtk::accessible::Property::Label("Mark Read")]);
        row.append(&content);
        if mark_read_action {
            row.append(&read_toggle);
        }
        item.set_child(Some(&row));
        let bound = Rc::new(RefCell::new(
            None::<(EntryObject, adw::glib::SignalHandlerId)>,
        ));
        let marker = marker.clone();
        item.connect_item_notify(move |item| {
            // A recycled row must not inherit an outgoing article's fade.
            if let Some(row) = item.child() {
                row.set_opacity(1.0);
                row.remove_css_class("restored-article");
            }
            if let Some((entry, signal)) = bound.borrow_mut().take() {
                entry.disconnect(signal);
            }
            let Some(entry) = item.item().and_downcast::<EntryObject>() else {
                return;
            };
            render_row(item, &entry, marker.get());
            if entry.reveal_pending()
                && let Some(row) = item.child()
            {
                row.add_css_class("restored-article");
            }
            let weak_item = item.downgrade();
            let marker = marker.clone();
            let signal = entry.connect_local("changed", false, move |values| {
                if let Some(item) = weak_item.upgrade() {
                    let entry = values[0].get::<EntryObject>().expect("changed row object");
                    render_row(&item, &entry, marker.get());
                }
                None
            });
            *bound.borrow_mut() = Some((entry, signal));
        });
    });
    list.set_factory(Some(&factory));

    InboxModel {
        store,
        selection,
        pager: Rc::default(),
    }
}

/// Fade only the outgoing content, keeping its allocation and text layout still.
/// Adwaita completes immediately for reduced motion and unmapped widgets.
pub fn fade_read_row(row: Option<gtk::Widget>, done: impl FnOnce() + 'static) {
    let Some(row) = row.filter(|row| row.is_mapped()) else {
        done();
        return;
    };
    let name = row.widget_name();
    let weak = row.downgrade();
    let target_name = name.clone();
    let target = adw::CallbackAnimationTarget::new(move |opacity| {
        if let Some(row) = weak.upgrade()
            && row.widget_name() == target_name
        {
            row.set_opacity(opacity);
        }
    });
    let animation = adw::TimedAnimation::new(&row, 1.0, 0.0, 160, target);
    animation.set_easing(adw::Easing::EaseOutCubic);
    let weak = row.downgrade();
    let done = RefCell::new(Some(done));
    animation.connect_done(move |_| {
        if let Some(row) = weak.upgrade()
            && row.widget_name() == name
        {
            row.set_opacity(1.0);
        }
        if let Some(done) = done.borrow_mut().take() {
            done();
        }
    });
    animation.play();
}

fn render_row(item: &gtk::ListItem, entry: &EntryObject, open_id: Option<i64>) {
    let row = item
        .child()
        .and_downcast::<gtk::Box>()
        .expect("factory child must be a GtkBox");
    row.set_widget_name(&format!("article-{}", entry.entry().id));
    let content = row
        .first_child()
        .and_downcast::<gtk::Box>()
        .expect("first row child must be the content box");
    let title = content
        .first_child()
        .and_downcast::<gtk::Label>()
        .expect("first row child must be the title label");
    title.set_label(&entry.entry().title);
    // Apply the weight to the text itself so the read-state distinction
    // survives theme rules in both light and dark mode. Always replace the
    // attributes: recycled rows may previously have held the other state.
    let attributes = gtk::pango::AttrList::new();
    attributes.insert(gtk::pango::AttrInt::new_weight(if entry.entry().read {
        gtk::pango::Weight::Normal
    } else {
        gtk::pango::Weight::Bold
    }));
    title.set_attributes(Some(&attributes));
    if entry.entry().read {
        title.remove_css_class("unread");
    } else {
        title.add_css_class("unread");
    }
    set_open_marker(&row, &entry.entry(), open_id);
    if let Some(read_toggle) = content.next_sibling().and_downcast::<gtk::Button>() {
        let is_read = entry.entry().read;
        let label = if is_read { "Mark Unread" } else { "Mark Read" };
        read_toggle.set_icon_name(if is_read {
            "mail-unread-symbolic"
        } else {
            "mail-read-symbolic"
        });
        read_toggle.set_tooltip_text(Some(label));
        read_toggle.update_property(&[gtk::accessible::Property::Label(label)]);
        read_toggle.set_action_name(Some(if is_read {
            "win.mark-unread"
        } else {
            "win.mark-read"
        }));
        read_toggle.set_action_target_value(Some(&entry.entry().id.to_variant()));
    }
}

pub fn replace(model: &InboxModel, entries: Vec<Entry>) {
    let selected_id = model
        .selection
        .selected_item()
        .and_downcast::<EntryObject>()
        .map(|item| item.entry().id);
    // Update content in place; only changes to article order/membership should
    // invalidate GTK rows and its keyboard cursor.
    let previous = (0..model.store.n_items())
        .map(|index| {
            model
                .store
                .item(index)
                .and_downcast::<EntryObject>()
                .unwrap()
        })
        .collect::<Vec<_>>();
    let existing = previous
        .iter()
        .map(|item| (item.entry().id, item))
        .collect::<HashMap<_, _>>();
    for entry in &entries {
        if let Some(item) = existing.get(&entry.id)
            && *item.entry() != *entry
        {
            item.update(entry.clone());
        }
    }
    let prefix = previous
        .iter()
        .zip(&entries)
        .take_while(|(old, new)| old.entry().id == new.id)
        .count();
    let suffix = previous[prefix..]
        .iter()
        .rev()
        .zip(entries[prefix..].iter().rev())
        .take_while(|(old, new)| old.entry().id == new.id)
        .count();
    let old_end = previous.len() - suffix;
    let new_end = entries.len() - suffix;
    let selected_position =
        selected_id.and_then(|id| entries.iter().position(|entry| entry.id == id));
    if prefix != old_end || prefix != new_end {
        let replacements = entries
            .into_iter()
            .skip(prefix)
            .take(new_end - prefix)
            .map(|entry| {
                if let Some(item) = existing.get(&entry.id) {
                    (*item).clone()
                } else {
                    EntryObject::new(entry)
                }
            })
            .collect::<Vec<_>>();
        model
            .store
            .splice(prefix as u32, (old_end - prefix) as u32, &replacements);
    }
    if selected_id.is_some() {
        model.selection.set_selected(
            selected_position.map_or(gtk::INVALID_LIST_POSITION, |position| position as u32),
        );
    }
}

/// Append a keyset page without cloning or rebuilding existing summary objects.
pub fn append_page(model: &InboxModel, mut entries: Vec<Entry>) {
    let mut incoming = entries.iter().map(|entry| entry.id).collect::<HashSet<_>>();
    for item in model.store.iter::<EntryObject>().filter_map(Result::ok) {
        incoming.remove(&item.entry().id);
    }
    entries.retain(|entry| incoming.contains(&entry.id));
    if entries.is_empty() {
        return;
    }
    let count = model.store.n_items();
    let last = model
        .store
        .item(count.saturating_sub(1))
        .and_downcast::<EntryObject>();
    if last.is_none_or(|last| {
        entries.iter().all(|entry| {
            (entry.published_at_ms, entry.id) < (last.entry().published_at_ms, last.entry().id)
        })
    }) {
        let objects = entries
            .into_iter()
            .map(EntryObject::new)
            .collect::<Vec<_>>();
        model.store.splice(count, 0, &objects);
    } else {
        // Undo can insert an older article ahead of an unvisited page. Preserve order.
        let mut all = model
            .store
            .iter::<EntryObject>()
            .filter_map(Result::ok)
            .map(|item| item.entry().clone())
            .collect::<Vec<_>>();
        all.extend(entries);
        all.sort_by_key(|entry| std::cmp::Reverse((entry.published_at_ms, entry.id)));
        replace(model, all);
    }
}

fn find_row(model: &InboxModel, matches: impl Fn(&Entry) -> bool) -> Option<(u32, EntryObject)> {
    (0..model.store.n_items()).find_map(|position| {
        let object = model.store.item(position).and_downcast::<EntryObject>()?;
        let found = matches(&object.entry());
        found.then_some((position, object))
    })
}

pub fn update_entry(model: &InboxModel, entry: Entry) -> bool {
    let Some((_, object)) = find_row(model, |item| item.id == entry.id) else {
        return false;
    };
    object.update(entry);
    true
}

pub fn entry_at(model: &InboxModel, position: u32) -> Option<Entry> {
    model
        .store
        .item(position)
        .and_downcast::<EntryObject>()
        .map(|object| object.entry().clone())
}

pub fn selected_from_list(list: &gtk::ListView) -> Option<Entry> {
    let selection = list.model()?.downcast::<gtk::SingleSelection>().ok()?;
    selection
        .item(selection.selected())?
        .downcast::<EntryObject>()
        .ok()
        .map(|item| item.entry().clone())
}

fn set_open_marker(row: &gtk::Box, entry: &Entry, open_id: Option<i64>) {
    let is_open = open_id == Some(entry.id);
    if is_open {
        row.add_css_class("open-article");
    } else {
        row.remove_css_class("open-article");
    }
    let metadata_label = row
        .first_child()
        .and_downcast::<gtk::Box>()
        .and_then(|content| content.first_child())
        .and_then(|title| title.next_sibling())
        .and_downcast::<gtk::Label>()
        .expect("article row must contain a metadata label");
    let description = if is_open {
        format!("Open in reader · {}", metadata(entry))
    } else {
        metadata(entry)
    };
    metadata_label.set_label(&description);
}

pub fn refresh_open_marker(list: &gtk::ListView, open_id: Option<i64>) {
    fn visit(widget: &gtk::Widget, list: &gtk::ListView, open_id: Option<i64>) {
        if widget.has_css_class("article-row") {
            if let Some(entry_id) = widget
                .widget_name()
                .strip_prefix("article-")
                .and_then(|id| id.parse::<i64>().ok())
                // Rebinding already refreshes metadata. Only the old and new
                // open rows need a model lookup during reader navigation.
                && widget.has_css_class("open-article") != (Some(entry_id) == open_id)
                && let Some(position) = position_of_id(list, entry_id)
                && let Some(selection) = list.model().and_downcast::<gtk::SingleSelection>()
                && let Some(entry) = selection.item(position).and_downcast::<EntryObject>()
                && let Ok(row) = widget.clone().downcast::<gtk::Box>()
            {
                set_open_marker(&row, &entry.entry(), open_id);
            }
            return;
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            visit(&widget, list, open_id);
            child = widget.next_sibling();
        }
    }
    visit(list.upcast_ref(), list, open_id);
}

pub fn selected_id(list: &gtk::ListView) -> Option<i64> {
    let selection = list.model().and_downcast::<gtk::SingleSelection>()?;
    let item = selection.selected_item().and_downcast::<EntryObject>()?;
    Some(item.entry().id)
}

pub fn select_id(list: &gtk::ListView, entry_id: i64) -> bool {
    let Some(selection) = list.model().and_downcast::<gtk::SingleSelection>() else {
        return false;
    };
    let Some(position) = position_of_id(list, entry_id) else {
        return false;
    };
    selection.set_selected(position);
    true
}

pub fn move_cursor(list: &gtk::ListView, direction: i32) -> bool {
    let Some(selection) = list.model().and_downcast::<gtk::SingleSelection>() else {
        return false;
    };
    let Some(position) = adjacent_position(selection.selected(), selection.n_items(), direction)
    else {
        return false;
    };
    list.grab_focus();
    selection.set_selected(position);
    list.scroll_to(position, gtk::ListScrollFlags::FOCUS, None);
    true
}

pub fn select_next_unread(list: &gtk::ListView, pending: &HashSet<i64>) {
    let Some(selection) = list.model().and_downcast::<gtk::SingleSelection>() else {
        return;
    };
    let selected = selection.selected();
    if selected == gtk::INVALID_LIST_POSITION {
        return;
    }
    let count = selection.n_items();
    let next = ((selected + 1)..count)
        .chain((0..selected).rev())
        .find(|position| {
            selection
                .item(*position)
                .and_downcast::<EntryObject>()
                .is_some_and(|item| !item.entry().read && !pending.contains(&item.entry().id))
        });
    if let Some(next) = next {
        selection.set_selected(next);
        if list.is_mapped() {
            list.scroll_to(next, gtk::ListScrollFlags::FOCUS, None);
        }
    } else {
        selection.set_selected(gtk::INVALID_LIST_POSITION);
    }
}

pub fn position_of_id(list: &gtk::ListView, entry_id: i64) -> Option<u32> {
    let selection = list.model().and_downcast::<gtk::SingleSelection>()?;
    (0..selection.n_items()).find(|position| {
        selection
            .item(*position)
            .and_downcast::<EntryObject>()
            .is_some_and(|item| item.entry().id == entry_id)
    })
}

pub fn entry_by_id(model: &InboxModel, entry_id: i64) -> Option<Entry> {
    let (_, object) = find_row(model, |item| item.id == entry_id)?;
    Some(object.entry().clone())
}

pub fn remove_entry(model: &InboxModel, entry_id: i64) -> Option<Entry> {
    let (position, object) = find_row(model, |item| item.id == entry_id)?;
    let entry = object.entry().clone();
    model.store.remove(position);
    Some(entry)
}

pub fn insert_entry(model: &InboxModel, entry: Entry, reveal: bool) -> EntryObject {
    let position = find_row(model, |existing| {
        (existing.published_at_ms, existing.id) < (entry.published_at_ms, entry.id)
    })
    .map_or_else(|| model.store.n_items(), |(position, _)| position);
    let object = EntryObject::new(entry);
    object.set_reveal_pending(reveal);
    model.store.insert(position, &object);
    object
}

/// Undo may restore many offscreen articles. Only the first allocation may
/// start a reveal; ordinary scrolling must never animate those articles later.
pub fn finish_undo_reveals(list: &gtk::ListView, entries: Vec<EntryObject>) {
    if entries.is_empty() {
        return;
    }
    let clear = move || {
        for entry in &entries {
            entry.set_reveal_pending(false);
        }
    };
    if !list.is_mapped() {
        clear();
        return;
    }
    let allocated = Cell::new(false);
    list.add_tick_callback(move |_, _| {
        if !allocated.replace(true) {
            return adw::glib::ControlFlow::Continue;
        }
        clear();
        adw::glib::ControlFlow::Break
    });
}

fn adjacent_position(selected: u32, count: u32, direction: i32) -> Option<u32> {
    if count == 0 {
        return None;
    }
    if selected == gtk::INVALID_LIST_POSITION {
        return Some(if direction < 0 { count - 1 } else { 0 });
    }
    Some(if direction < 0 {
        selected.saturating_sub(direction.unsigned_abs())
    } else {
        selected
            .saturating_add(direction.unsigned_abs())
            .min(count - 1)
    })
}

fn metadata(entry: &Entry) -> String {
    let mut parts = Vec::new();
    if !entry.feed_title.trim().is_empty() {
        parts.push(entry.feed_title.trim().to_owned());
    }
    if entry.read {
        parts.push("Read".into());
    }
    if let Some(author) = entry
        .author
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        parts.push(author.to_owned());
    }
    if entry.reading_minutes > 0 {
        parts.push(format!("{} min", entry.reading_minutes));
    }
    if let Some(age) = age(entry.published_at_ms) {
        parts.push(age);
    }
    if let Some(state) = entry.delivery_state {
        parts.push(match state {
            DeliveryState::Queued | DeliveryState::Sending => "Karakeep queued".into(),
            DeliveryState::Saved => "In Karakeep".into(),
            DeliveryState::NeedsAttention => "Karakeep needs attention".into(),
        });
    }
    parts.join(" · ")
}

fn age(published_at_ms: i64) -> Option<String> {
    if published_at_ms <= 0 {
        return None;
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    let seconds = now_ms.saturating_sub(published_at_ms).max(0) / 1_000;
    Some(match seconds {
        0..=59 => "now".into(),
        60..=3_599 => format!("{}m", seconds / 60),
        3_600..=86_399 => format!("{}h", seconds / 3_600),
        86_400..=604_799 => format!("{}d", seconds / 86_400),
        _ => format!("{}w", seconds / 604_800),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_entry(id: i64) -> Entry {
        Entry {
            id,
            account_id: 1,
            feed_id: 2,
            feed_title: "Example".into(),
            category_title: String::new(),
            title: format!("Story {id}"),
            url: format!("https://example.com/{id}"),
            author: None,
            published_at_ms: 0,
            html: String::new(),
            content_revision: 0,
            read: false,
            starred: false,
            reading_minutes: 3,
            delivery_state: None,
            delivery_error: None,
        }
    }

    #[test]
    fn sync_toast_reports_membership_and_content_changes_not_total_unread() {
        let before = vec![example_entry(1), example_entry(2), example_entry(3)];
        let mut changed = example_entry(2);
        changed.title = "Updated story".into();
        let after = vec![example_entry(4), changed, example_entry(3)];
        let summary = InboxChanges::between(&before, &after, &[4].into());
        assert_eq!(
            summary,
            InboxChanges {
                added: 1,
                updated: 1
            }
        );
        assert_eq!(
            summary.toast_message(),
            Some("1 new article · 1 updated".into())
        );
        assert_eq!(
            InboxChanges::between(&after, &after, &[3].into()).toast_message(),
            None
        );
    }

    #[test]
    fn sync_toast_ignores_articles_leaving_the_inbox() {
        let before = vec![example_entry(1)];
        // A previously off-page unread article replaces the removed row.
        let after = vec![example_entry(2)];
        let changes = InboxChanges::between(&before, &after, &Default::default());

        assert_eq!(changes.toast_message(), None);
    }

    #[test]
    fn sync_toast_pluralizes_arrivals() {
        let summary =
            InboxChanges::between(&[], &[example_entry(1), example_entry(2)], &[1, 2].into());
        assert_eq!(summary.toast_message(), Some("2 new articles".into()));
    }

    #[test]
    fn list_selection_survives_refresh_and_skips_pending_dismissals() {
        gtk::init().expect("GTK is available for the selection test");
        let store = gio::ListStore::new::<EntryObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(false);
        let model = InboxModel {
            store,
            selection,
            pager: Rc::default(),
        };
        replace(&model, vec![example_entry(2), example_entry(1)]);
        model.selection.set_selected(1);

        replace(
            &model,
            vec![example_entry(3), example_entry(2), example_entry(1)],
        );
        let selected = model
            .selection
            .selected_item()
            .and_downcast::<EntryObject>()
            .expect("the selected article remains in the model");
        assert_eq!(selected.entry().id, 1);
        assert_eq!(model.selection.selected(), 2);
        let mut navigation_entry = selected.shared_entry();
        assert!(std::sync::Arc::ptr_eq(
            &navigation_entry,
            &selected.shared_entry()
        ));
        std::sync::Arc::make_mut(&mut navigation_entry).read = true;
        assert!(
            !selected.entry().read,
            "navigation state must not mutate the list snapshot"
        );

        let changes = Rc::new(Cell::new(0));
        model.store.connect_items_changed({
            let changes = changes.clone();
            move |_, _, _, _| changes.set(changes.get() + 1)
        });
        replace(
            &model,
            vec![example_entry(3), example_entry(2), example_entry(1)],
        );
        assert_eq!(changes.get(), 0, "unchanged refresh emits no model changes");
        let retained = model.store.item(1).unwrap();
        replace(
            &model,
            vec![example_entry(2), example_entry(4), example_entry(1)],
        );
        assert_eq!(changes.get(), 1, "mixed changes are delivered atomically");
        assert_eq!(model.store.item(0).unwrap(), retained);
        assert_eq!(model.selection.selected(), 2);
        replace(&model, vec![example_entry(4)]);
        assert_eq!(model.selection.selected(), gtk::INVALID_LIST_POSITION);
        replace(&model, Vec::new());
        assert_eq!(model.store.n_items(), 0);

        let list = gtk::ListView::new(None::<gtk::SelectionModel>, None::<gtk::ListItemFactory>);
        let model = configure(&list, Rc::new(Cell::new(None)));
        replace(
            &model,
            vec![example_entry(1), example_entry(2), example_entry(3)],
        );
        model.selection.set_selected(0);

        select_next_unread(&list, &HashSet::from([2]));

        assert_eq!(selected_id(&list), Some(3));
        assert!(!entry_at(&model, 0).expect("first row remains").read);

        // A content update must leave a deeply scrolled GTK row, its focus,
        // and the viewport intact, while updating the bound labels/actions.
        let window = gtk::Window::builder()
            .default_width(480)
            .default_height(400)
            .build();
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_child(Some(&list));
        window.set_child(Some(&scroller));
        let mut entries = (0..200).map(example_entry).collect::<Vec<_>>();
        replace(&model, entries.clone());
        window.present();
        let settle = || {
            let context = adw::glib::MainContext::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(150);
            while std::time::Instant::now() < deadline {
                while context.pending() {
                    context.iteration(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        };
        settle();
        select_id(&list, 100);
        list.scroll_to(100, gtk::ListScrollFlags::FOCUS, None);
        settle();
        let focus = gtk::prelude::GtkWindowExt::focus(&window).expect("deep row has focus");
        let offset = scroller.vadjustment().value();
        assert!(
            offset > 400.0,
            "fixture is well below the top: offset={offset}, upper={}, page={}, height={}, mapped={}, selection={}",
            scroller.vadjustment().upper(),
            scroller.vadjustment().page_size(),
            window.height(),
            list.is_mapped(),
            model.selection.selected()
        );
        let object = model.store.item(100).and_downcast::<EntryObject>().unwrap();
        let snapshot = object.shared_entry();
        let changes = Rc::new(Cell::new(0));
        model.store.connect_items_changed({
            let changes = changes.clone();
            move |_, _, _, _| changes.set(changes.get() + 1)
        });
        entries[100].read = true;
        assert!(update_entry(&model, entries[100].clone()));
        entries[4].starred = true;
        replace(&model, entries.clone());
        settle();
        assert_eq!(changes.get(), 0, "content updates do not replace GTK rows");
        assert_eq!(model.store.item(100).unwrap(), object);
        assert_eq!(selected_id(&list), Some(100));
        assert_eq!(gtk::prelude::GtkWindowExt::focus(&window), Some(focus));
        assert!((scroller.vadjustment().value() - offset).abs() < 1.0);
        assert!(
            !snapshot.read,
            "previous navigation snapshots stay immutable"
        );
        assert!(object.entry().read);
        fn row_named(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
            if widget.widget_name() == name {
                return Some(widget.clone());
            }
            let mut child = widget.first_child();
            while let Some(widget) = child {
                if let Some(row) = row_named(&widget, name) {
                    return Some(row);
                }
                child = widget.next_sibling();
            }
            None
        }
        let row = row_named(list.upcast_ref(), "article-100").expect("updated row remains mapped");
        refresh_open_marker(&list, Some(100));
        assert!(row.has_css_class("open-article"));
        refresh_open_marker(&list, Some(100));
        assert!(row.has_css_class("open-article"));
        refresh_open_marker(&list, None);
        assert!(!row.has_css_class("open-article"));
        assert_eq!(model.selection.selected(), 100);
        let content = row.first_child().unwrap();
        let title = content.first_child().and_downcast::<gtk::Label>().unwrap();
        assert!(
            !title.has_css_class("unread"),
            "bound row reflects the read update"
        );
        let button = content
            .next_sibling()
            .and_downcast::<gtk::Button>()
            .unwrap();
        assert_eq!(button.action_name().as_deref(), Some("win.mark-unread"));
        // Further updates to a formerly bound object must not repaint a recycled row.
        list.scroll_to(180, gtk::ListScrollFlags::FOCUS, None);
        settle();
        entries[100].title = "Updated offscreen".into();
        update_entry(&model, entries[100].clone());
        list.scroll_to(100, gtk::ListScrollFlags::FOCUS, None);
        settle();
        let row = row_named(list.upcast_ref(), "article-100").unwrap();
        let title = row
            .first_child()
            .unwrap()
            .first_child()
            .and_downcast::<gtk::Label>()
            .unwrap();
        assert_eq!(title.label(), "Updated offscreen");
        window.close();
        settle();
    }

    #[test]
    #[ignore = "manual synthetic performance probe; run alone with --nocapture"]
    fn large_list_refresh_performance() {
        gtk::init().unwrap();
        let store = gio::ListStore::new::<EntryObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        let model = InboxModel {
            store,
            selection,
            pager: Rc::default(),
        };
        let entries = (0..5000)
            .map(|id| Entry {
                html: "x".repeat(16 * 1024),
                content_revision: 0,
                ..example_entry(id)
            })
            .collect::<Vec<_>>();
        replace(&model, entries.clone());
        for scenario in ["unchanged", "prepend", "reverse", "remove-half"] {
            let mut incoming = entries.clone();
            match scenario {
                "prepend" => incoming.insert(0, example_entry(5001)),
                "reverse" => incoming.reverse(),
                "remove-half" => incoming.retain(|entry| entry.id % 2 == 0),
                _ => {}
            }
            let start = std::time::Instant::now();
            replace(&model, incoming);
            eprintln!(
                "5000 articles, 16 KiB bodies, {scenario}: {:?}",
                start.elapsed()
            );
            replace(&model, entries.clone());
        }
    }

    #[test]
    fn metadata_contains_the_useful_compact_fields() {
        let entry = Entry {
            id: 1,
            account_id: 1,
            feed_id: 2,
            feed_title: "Example".into(),
            category_title: String::new(),
            title: "Story".into(),
            url: "https://example.com/story".into(),
            author: Some("Ada".into()),
            published_at_ms: 0,
            html: String::new(),
            content_revision: 0,
            read: false,
            starred: false,
            reading_minutes: 3,
            delivery_state: None,
            delivery_error: None,
        };
        assert_eq!(metadata(&entry), "Example · Ada · 3 min");
        let future = Entry {
            published_at_ms: i64::MAX,
            author: Some(" ".into()),
            ..entry
        };
        assert_eq!(metadata(&future), "Example · 3 min · now");
    }

    #[test]
    fn list_navigation_selects_without_wrapping_or_activating() {
        assert_eq!(adjacent_position(gtk::INVALID_LIST_POSITION, 3, 1), Some(0));
        assert_eq!(
            adjacent_position(gtk::INVALID_LIST_POSITION, 3, -1),
            Some(2)
        );
        assert_eq!(adjacent_position(0, 3, -1), Some(0));
        assert_eq!(adjacent_position(1, 3, 1), Some(2));
        assert_eq!(adjacent_position(2, 3, 1), Some(2));
        assert_eq!(adjacent_position(0, 0, 1), None);
        assert_eq!(adjacent_position(12, 30, 8), Some(20));
        assert_eq!(adjacent_position(12, 30, -8), Some(4));
        assert_eq!(adjacent_position(28, 30, 8), Some(29));
        assert_eq!(adjacent_position(2, 30, -8), Some(0));
    }
}
