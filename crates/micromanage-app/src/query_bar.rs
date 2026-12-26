//! The query bar of the Search page: the KQL text, its errors, suggestions and
//! hover text. Core decides what they are; the bar places them.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    App, Bounds, Context, Entity, EventEmitter, Focusable, MouseButton, Pixels, Subscription, Task,
    Window, canvas, div, fill, point, prelude::*, px, size,
};
use gpui_component::input::{Input, InputEvent, InputState};
use micromanage_core::search::{self, Diagnostic, Hover, START, Suggestions};
use micromanage_core::time::Ts;
use rust_i18n::t;

use crate::store::Store;
use crate::theme::{Text, TextStyle, panel, tokens};

/// How long typing rests before the index is asked for values.
const PAUSE: Duration = Duration::from_millis(120);
/// The time the index has to find values.
const LOOKUP_LIMIT: Duration = Duration::from_secs(2);
/// The height of the suggestion list before it scrolls.
const LIST_HEIGHT: f32 = 300.;

/// The user asked to run the query.
pub struct Submitted;

#[derive(Default)]
struct Menu {
    cursor: usize,
    found: Suggestions,
    selected: Option<usize>,
    pending: Option<Task<()>>,
    /// Ends the running lookup.
    stop: Arc<AtomicBool>,
}

impl Drop for Menu {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Menu {
    fn stale(&self, input: &InputState) -> bool {
        input.cursor() != self.cursor || !input.selected_range().is_empty()
    }

    fn open(&self) -> bool {
        self.pending.is_some() || !self.found.items.is_empty()
    }
}

pub struct QueryBar {
    store: Entity<Store>,
    input: Entity<InputState>,
    menu: Menu,
    list: gpui::ScrollHandle,
    errors: Vec<Diagnostic>,
    /// The error or the word under the pointer.
    hint: Option<Hover>,
    /// The time range that suggested values come from.
    pub range: Option<(Ts, Ts)>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<Submitted> for QueryBar {}

/// The errors worth marking while the user types: not one at the cursor, where
/// the text is still being written.
fn marked(errors: Vec<Diagnostic>, cursor: usize) -> Vec<Diagnostic> {
    errors
        .into_iter()
        .filter(|e| !(e.span.start..=e.span.end).contains(&cursor))
        .collect()
}

/// The bytes an error underlines. One at the end of the text has no characters,
/// so it takes the last one.
fn underlined(e: &Diagnostic, text: &str) -> Range<usize> {
    if e.span.start < e.span.end {
        return e.span.start..e.span.end;
    }
    let end = e.span.end.min(text.len());
    let start = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
    start..end
}

impl QueryBar {
    pub fn new(store: Entity<Store>, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(t!("search.hint").to_string())
                .default_value(START)
        });
        input.update(cx, |i, cx| {
            i.set_selected_range(START.len()..START.len(), cx)
        });
        let subs = vec![
            cx.observe(&input, |s, input, cx| {
                if s.menu.open() && s.menu.stale(input.read(cx)) {
                    s.dismiss(cx);
                }
            }),
            cx.subscribe_in(&input, w, |s, _, e: &InputEvent, w, cx| match e {
                // Handle Enter only here. The input action can fire even when
                // a raw key-down listener stops propagation.
                InputEvent::PressEnter { .. } => match s.menu.selected {
                    Some(i) => s.accept(i, w, cx),
                    None => s.submit(cx),
                },
                InputEvent::Change => {
                    s.check(cx);
                    s.suggest(cx)
                }
                InputEvent::Blur => s.dismiss(cx),
                InputEvent::Focus => {}
            }),
        ];
        QueryBar {
            store,
            input,
            menu: Menu::default(),
            list: gpui::ScrollHandle::new(),
            errors: Vec::new(),
            hint: None,
            range: None,
            _subs: subs,
        }
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_text(&mut self, text: String, w: &mut Window, cx: &mut Context<Self>) {
        let end = text.len();
        self.input.update(cx, |i, cx| {
            i.set_value(text, w, cx);
            i.set_selected_range(end..end, cx);
        });
        self.dismiss(cx);
    }

    pub fn focus(&self, w: &mut Window, cx: &mut App) {
        w.focus(&self.input.read(cx).focus_handle(cx), cx)
    }

    /// Runs the query, and marks every error in it, also one at the cursor.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        self.dismiss(cx);
        self.errors = search::check(&self.text(cx));
        cx.emit(Submitted);
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        self.errors = marked(search::check(&input.value()), input.cursor());
        self.hint = None;
        cx.notify();
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.menu = Menu::default();
        cx.notify();
    }

    fn suggest(&mut self, cx: &mut Context<Self>) {
        self.dismiss(cx);
        self.hint = None;
        let input = self.input.read(cx);
        if !input.selected_range().is_empty() {
            return;
        }
        let (text, cursor) = (input.value(), input.cursor());
        self.menu.cursor = cursor;
        let known = search::complete(&text, cursor);
        let (Some(lookup), Some(index)) =
            (search::lookup(&text, cursor), self.store.read(cx).index())
        else {
            self.menu.found = known;
            return;
        };
        let (stop, range) = (self.menu.stop.clone(), self.range);
        self.menu.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let found = cx
                .background_executor()
                .spawn(async move {
                    let mut index = index.lock().ok()?;
                    let search = index.start_search(stop, LOOKUP_LIMIT).ok()?;
                    let found = search.suggest(&lookup, range).ok()?;
                    Some((found, lookup.is_value()))
                })
                .await;
            this.update(cx, |s, cx| {
                s.menu.pending = None;
                s.menu.found = match found {
                    Some((found, values)) => known.with_index(found, values),
                    None => known,
                };
                cx.notify()
            })
            .ok();
        }));
    }

    fn accept(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let menu = std::mem::take(&mut self.menu);
        let input = self.input.read(cx);
        if menu.stale(input) {
            return;
        }
        let Some((range, text)) = menu.found.edit(&input.value(), i) else {
            return;
        };
        self.input.update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            input.replace(text, w, cx);
        });
        self.check(cx);
        // The replacement does not count as typing, so ask for what comes next.
        self.suggest(cx);
    }

    fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        self.menu.selected = Some(i);
        self.list.scroll_to_item(i);
        cx.notify();
    }

    /// Returns true when the key was for the suggestions.
    fn key(&mut self, e: &gpui::KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if e.keystroke.modifiers != Default::default() {
            return false;
        }
        let key = e.keystroke.key.as_str();
        let n = self.menu.found.items.len();
        let current = self.menu.selected;
        match key {
            "escape" if self.menu.open() => self.dismiss(cx),
            // Asks for suggestions without typing.
            "down" if n == 0 => self.suggest(cx),
            "down" => self.select(current.map_or(0, |i| (i + 1) % n), cx),
            "up" if n > 0 => self.select(current.map_or(n - 1, |i| (i + n - 1) % n), cx),
            "tab" if n > 0 => self.accept(current.unwrap_or(0), w, cx),
            _ => return false,
        }
        true
    }

    /// Explains the error or the word at the pointer.
    fn point_at(&mut self, at: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let text = input.value();
        let inside = |span: &Range<usize>| {
            input
                .range_to_bounds(span)
                .is_some_and(|b| b.contains(&at) && input.input_bounds().contains(&at))
        };
        let error = self
            .errors
            .iter()
            .map(|e| (underlined(e, &text), e))
            .find(|(span, _)| inside(span))
            .map(|(span, e)| Hover {
                span,
                title: e.message.clone(),
                text: String::new(),
            });
        let hint = error.or_else(|| {
            let (offset, _) = input.index_for_mouse_position(at);
            search::hover(&text, offset).filter(|h| inside(&h.span))
        });
        if hint != self.hint {
            self.hint = hint;
            cx.notify();
        }
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let rows = self.menu.found.items.iter().enumerate().map(|(i, item)| {
            div()
                .id(("suggest", i))
                .flex_none()
                .flex()
                .gap(px(16.))
                .px(px(10.))
                .py(px(5.))
                .cursor_pointer()
                .when(self.menu.selected == Some(i), |d| d.bg(t.soft_hl))
                .hover(|d| d.bg(t.ground))
                .child(
                    div()
                        .flex_none()
                        .max_w_2_3()
                        .truncate()
                        .child(item.label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_color(t.ink_muted)
                        .child(item.detail.clone()),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |s, _, w, cx| {
                        w.prevent_default();
                        cx.stop_propagation();
                        s.accept(i, w, cx)
                    }),
                )
        });
        panel(t)
            .id("suggestions")
            .w_full()
            .max_h(px(LIST_HEIGHT))
            .flex()
            .flex_col()
            .occlude()
            .overflow_y_scroll()
            .track_scroll(&self.list)
            .children(rows)
    }

    /// The hover text, under the word it is about.
    fn render_hint(&self, h: &Hover, cx: &App) -> impl IntoElement {
        let t = tokens(cx);
        let input = self.input.read(cx);
        let left = input
            .range_to_bounds(&h.span)
            .map_or(px(0.), |b| b.origin.x - input.input_bounds().origin.x)
            .max(px(0.));
        div().pl(left).child(
            panel(t)
                .max_w(px(520.))
                .px(px(10.))
                .py(px(6.))
                .child(h.title.clone())
                .when(!h.text.is_empty(), |d| {
                    d.child(
                        div()
                            .text(Text::Caption)
                            .text_color(t.ink_muted)
                            .child(h.text.clone()),
                    )
                }),
        )
    }

    /// Lines under the errors, over the laid out text.
    fn underlines(&self, cx: &App) -> impl IntoElement {
        let input = self.input.clone();
        let color = tokens(cx).trace;
        let text = input.read(cx).value();
        let spans: Vec<Range<usize>> = self.errors.iter().map(|e| underlined(e, &text)).collect();
        canvas(
            |_, _, _| (),
            move |_: Bounds<Pixels>, _, window, cx| {
                let input = input.read(cx);
                let clip = input.input_bounds();
                for b in spans.iter().filter_map(|s| input.range_to_bounds(s)) {
                    let left = b.left().max(clip.left());
                    let width = b.right().min(clip.right()) - left;
                    if width > px(0.) {
                        let line =
                            Bounds::new(point(left, b.bottom() - px(2.)), size(width, px(2.)));
                        window.paint_quad(fill(line, color));
                    }
                }
            },
        )
        .absolute()
        .size_full()
    }
}

impl Render for QueryBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let below = if !self.menu.found.items.is_empty() {
            Some(self.render_menu(cx).into_any_element())
        } else {
            self.hint
                .as_ref()
                .map(|h| self.render_hint(h, cx).into_any_element())
        };
        div()
            .id("query-bar")
            .relative()
            .w_full()
            .child(Input::new(&self.input))
            .child(self.underlines(cx))
            .capture_key_down(cx.listener(|s, e: &gpui::KeyDownEvent, w, cx| {
                if s.key(e, w, cx) {
                    cx.stop_propagation();
                    w.prevent_default();
                }
            }))
            .on_mouse_move(
                cx.listener(|s, e: &gpui::MouseMoveEvent, _, cx| s.point_at(e.position, cx)),
            )
            .on_hover(cx.listener(|s, over: &bool, _, cx| {
                if !over && s.hint.take().is_some() {
                    cx.notify()
                }
            }))
            .children(below.map(|b| {
                div()
                    .absolute()
                    .top_full()
                    .left_0()
                    .w_full()
                    .child(gpui::deferred(b))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_at_the_cursor_waits() {
        let text = "Events | where colour == 'red' | where siz";
        let errors = search::check(text);
        assert_eq!(errors.len(), 2);
        let while_typing = marked(errors.clone(), text.len());
        assert_eq!(while_typing.len(), 1);
        assert_eq!(&text[underlined(&while_typing[0], text)], "colour");
        assert_eq!(marked(errors, 0).len(), 2);
    }

    #[test]
    fn an_error_at_the_end_underlines_the_last_character() {
        let text = "Events | where tool == 'é' and";
        let errors = search::check(text);
        assert_eq!(&text[underlined(&errors[0], text)], "d");
    }
}
