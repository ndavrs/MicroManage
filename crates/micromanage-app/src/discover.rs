//! Search runs a KQL query over every indexed event, including those with no
//! finding, and shows its rows, a histogram and value counts per field.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::{
    detail_pane::{DetailEvent, DetailPane},
    format,
    nav::{self, Page},
    pane::{self, Side, Split},
    query_bar::{QueryBar, Submitted},
    search_table::{RowEvent, Rows},
    store::{Changed, Store},
    theme::{CODE_FONT, Text, TextStyle, panel, space, tokens},
    widgets::{ButtonKind, button, heading, segmented},
};
use gpui::{
    AnyElement, App, Context, Entity, MouseButton, Subscription, Task, Window, div, prelude::*, px,
    relative,
};
use gpui_base::{Scrollbar, ScrollbarMode};
use gpui_component::table::{DataTable, TableState};
use micromanage_core::{
    search::{
        EventLine, FacetValue, Histogram, Query, Row, Search, SearchError, Summary, with_filter,
    },
    source::LineRef,
};
use rust_i18n::t;

const FIELDS: Split = Split {
    key: "search.fields",
    default: 230.,
    min: 155.,
    min_other: 300.,
    ..pane::SOURCE_PARTS
};
const DETAIL: Split = Split {
    key: "search.detail",
    default: 395.,
    min_other: 290.,
    ..pane::SOURCE_DETAIL
};
const CHART: Split = Split {
    key: "search.chart",
    sized: Side::First,
    default: 150.,
    min: 100.,
    min_other: 138.,
    ..pane::AGENTS_RUNS
};
/// Rows read at once.
const BATCH: usize = 100;
/// Most bars in the histogram.
const BARS: usize = 60;
/// The time a search has before it is stopped.
const LIMIT: Duration = Duration::from_secs(30);
const SCROLLBAR_SPACE: f32 = 14.;
/// The columns whose values the sidebar counts.
const FACETS: [&str; 13] = [
    "agent_type",
    "tool",
    "model",
    "kind",
    "project",
    "origin",
    "session",
    "target",
    "is_error",
    "permission",
    "stop_reason",
    "branch",
    "version",
];
/// Values shown per field before "Show all".
const TOP: usize = 6;
/// Most values "Show all" lists.
const ALL_CAP: usize = 1000;
/// The choice without a time range.
const ALL_TIME: usize = 2;
type Span = (i64, i64);

struct Results {
    query: Arc<Query>,
    summary: Summary,
    /// `None` when the rows are not events with a time.
    chart: Option<Histogram>,
    /// Up to TOP + 1 values per facet; one more than TOP means there are more.
    /// `None` when the result does not have the column.
    counts: Vec<Option<Vec<FacetValue>>>,
    all: Option<AllValues>,
}
/// What the page was asked for.
#[derive(Clone, PartialEq)]
pub struct Asked {
    text: String,
    query: String,
    range: Option<Span>,
    preset: usize,
}
impl Asked {
    /// A query over all time.
    pub fn all_time(query: String) -> Self {
        Self {
            text: query.clone(),
            query,
            range: None,
            preset: ALL_TIME,
        }
    }
}
/// Every value of one facet, up to ALL_CAP, and how many there are.
struct AllValues {
    facet: usize,
    values: Vec<FacetValue>,
    distinct: u64,
}
/// The time from bar `a` to bar `b`, in either order, inside the current range.
fn slice(h: &Histogram, a: usize, b: usize, range: Option<Span>) -> Option<Span> {
    let (from, to) = (
        h.bars.get(a.min(b))?.0,
        h.bars.get(a.max(b))?.0 + h.step - 1,
    );
    let (first, last) = range.unwrap_or((from, to));
    Some((from.max(first), to.min(last)))
}

fn all_values(s: &Search, q: &Query, facet: usize) -> Result<Option<AllValues>, SearchError> {
    let field = FACETS[facet];
    let values = s.facet(q, field, ALL_CAP)?;
    let distinct = s.distinct(q, field)?;
    Ok(values.zip(distinct).map(|(values, distinct)| AllValues {
        facet,
        values,
        distinct,
    }))
}

/// Everything the page shows for a query.
fn read(
    s: &Search,
    query: Arc<Query>,
    show_all: Option<usize>,
) -> Result<(Results, Vec<Row>), SearchError> {
    let q = &*query;
    let rows = s.rows(q, &[], BATCH)?;
    let summary = s.summary(q)?;
    let chart = match q.range().or(summary.span) {
        Some(span) => s.histogram(q, span, BARS)?,
        None => None,
    };
    let counts = FACETS
        .into_iter()
        .map(|field| s.facet(q, field, TOP + 1))
        .collect::<Result<_, _>>()?;
    let all = match show_all {
        Some(i) => all_values(s, q, i)?,
        None => None,
    };
    let results = Results {
        summary,
        chart,
        counts,
        all,
        query,
    };
    Ok((results, rows))
}

/// Why a search has no result.
fn explain(e: SearchError) -> String {
    match e {
        SearchError::Query(errors) => problems(&errors.iter().collect::<Vec<_>>()),
        SearchError::TimedOut => t!("search.timed_out", seconds = LIMIT.as_secs()).to_string(),
        SearchError::Value => t!("search.bad_value").to_string(),
        SearchError::Stopped => String::new(),
        SearchError::Index(e) => t!("error.index", detail = e).to_string(),
    }
}

/// KayCue's messages as they are, one per line, after the app's own words.
fn problems(errors: &[&micromanage_core::search::Diagnostic]) -> String {
    let mut lines = vec![t!("search.invalid").to_string()];
    lines.extend(errors.iter().map(|e| e.message.clone()));
    lines.join("\n")
}

pub struct Discover {
    focus: gpui::FocusHandle,
    store: Entity<Store>,
    bar: Entity<QueryBar>,
    table: Entity<TableState<Rows>>,
    detail: Entity<DetailPane>,
    _subs: Vec<Subscription>,
    active: bool,
    query: String,
    preset: usize,
    range: Option<Span>,
    more_error: Option<String>,
    /// The open row's transcript line.
    open: Option<EventLine>,
    opening: Option<Task<()>>,
    fields: Vec<bool>,
    /// The facet listing every value.
    show_all: Option<usize>,
    all_request: Option<Task<()>>,
    hover: Option<usize>,
    drag: Option<(usize, usize)>,
    field_scroll: gpui::ScrollHandle,
    request: Option<Task<()>>,
    /// Ends the queries of the search on show.
    stop: Arc<AtomicBool>,
    results: Option<Results>,
    message: String,
}

impl Discover {
    pub fn new(store: Entity<Store>, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let bar = cx.new(|cx| QueryBar::new(store.clone(), w, cx));
        let detail = cx.new(|_| DetailPane::new());
        let table = cx.new(|cx| {
            TableState::new(Rows::default(), w, cx)
                .col_movable(false)
                .col_selectable(false)
                // The page selects rows itself: only those that open a line.
                .row_selectable(false)
                .sortable(false)
        });
        let subs = vec![
            cx.subscribe_in(&bar, w, |s, _, _: &Submitted, _, cx| {
                s.query = s.bar.read(cx).text(cx);
                s.load(cx)
            }),
            cx.subscribe_in(&table, w, |s, _, e: &RowEvent, w, cx| match e {
                RowEvent::Clicked(i) => {
                    w.focus(&s.focus, cx);
                    if s.selected(cx) == Some(*i) {
                        s.toggle(cx)
                    } else {
                        s.show(*i, cx)
                    }
                }
                RowEvent::More => s.more(cx),
            }),
            cx.subscribe(&detail, |s, _, e: &DetailEvent, cx| {
                if matches!(e, DetailEvent::Close) {
                    s.close(cx)
                }
            }),
            cx.subscribe(&store, |s, _, _: &Changed, cx| {
                if s.active {
                    s.load(cx)
                }
            }),
        ];
        Self {
            focus: cx.focus_handle(),
            store,
            bar,
            table,
            detail,
            _subs: subs,
            active: false,
            query: String::new(),
            preset: ALL_TIME,
            range: None,
            more_error: None,
            open: None,
            opening: None,
            fields: (0..FACETS.len()).map(|i| i < 3).collect(),
            show_all: None,
            all_request: None,
            hover: None,
            drag: None,
            field_scroll: gpui::ScrollHandle::new(),
            request: None,
            stop: Arc::default(),
            results: None,
            message: String::new(),
        }
    }
    pub fn activate(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            self.active = true;
            self.load(cx)
        }
    }
    /// The query, what the bar holds and the time range.
    pub fn asked(&self, cx: &App) -> Asked {
        Asked {
            text: self.bar.read(cx).text(cx),
            query: self.query.clone(),
            range: self.range,
            preset: self.preset,
        }
    }
    /// Puts back a query, or runs one that did not come from the bar.
    pub fn ask(&mut self, a: Asked, w: &mut Window, cx: &mut Context<Self>) {
        self.bar.update(cx, |b, cx| b.set_text(a.text, w, cx));
        self.query = a.query;
        // The page loads the query itself when it opens for the first time.
        self.active = true;
        self.set_range(a.range, a.preset, cx)
    }
    pub fn focus(&self, w: &mut Window, cx: &mut App) {
        self.bar.update(cx, |b, cx| b.focus(w, cx))
    }
    fn set_range(&mut self, range: Option<Span>, preset: usize, cx: &mut Context<Self>) {
        self.range = range;
        self.preset = preset;
        self.bar.update(cx, |b, _| b.range = range);
        self.load(cx)
    }

    /// Runs `work` on the index in the background, then `done` with its result.
    /// A new search, or the time limit, stops it.
    fn run<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Search) -> Result<T, SearchError> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Context<Self>) + 'static,
    ) -> Option<Task<()>> {
        let index = self.store.read(cx).index()?;
        let stop = self.stop.clone();
        Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut index = index
                        .lock()
                        .map_err(|e| t!("error.index", detail = e).to_string())?;
                    let search = index.start_search(stop, LIMIT).map_err(explain)?;
                    work(&search).map_err(explain)
                })
                .await;
            this.update(cx, |s, cx| {
                done(s, result, cx);
                cx.notify()
            })
            .ok();
        }))
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.bar.update(cx, |b, cx| b.dismiss(cx));
        // Dropping a task prevents a late response from replacing newer
        // results. The flag also ends its query, so this one need not wait.
        self.stop.store(true, Ordering::Relaxed);
        self.stop = Arc::default();
        self.request = None;
        self.all_request = None;
        self.opening = None;
        self.results = None;
        self.hover = None;
        self.drag = None;
        self.more_error = None;
        self.open = None;
        cx.notify();
        let query = match Query::new(&self.query, self.range) {
            Ok(q) => Arc::new(q),
            Err(errors) => {
                self.message = problems(&errors.iter().collect::<Vec<_>>());
                return;
            }
        };
        let show_all = self.show_all;
        self.message = t!("search.loading").to_string();
        self.request = self.run(
            cx,
            move |s| read(s, query, show_all),
            |s, result, cx| {
                s.request = None;
                match result {
                    Ok((r, rows)) => {
                        s.table.update(cx, |t, cx| {
                            t.delegate_mut()
                                .set(r.query.columns(), rows, r.summary.rows);
                            t.refresh(cx);
                            t.scroll_to_row(0, cx);
                            t.scroll_to_col(0, cx);
                            cx.notify()
                        });
                        s.results = Some(r)
                    }
                    Err(e) => s.message = e,
                }
            },
        );
        if self.request.is_none() {
            self.message = t!("run.missing").to_string();
        }
    }
    /// Lists every value of facet `i`, or goes back to the top values.
    fn toggle_all(&mut self, i: usize, cx: &mut Context<Self>) {
        self.all_request = None;
        cx.notify();
        let Some(r) = &mut self.results else { return };
        r.all = None;
        if self.show_all == Some(i) {
            self.show_all = None;
            return;
        }
        self.show_all = Some(i);
        self.fields[i] = true;
        let query = r.query.clone();
        self.all_request = self.run(
            cx,
            move |s| all_values(s, &query, i),
            |s, all, _| {
                s.all_request = None;
                match (all, &mut s.results) {
                    (Ok(all), Some(r)) => r.all = all,
                    (Err(e), _) => s.more_error = Some(e),
                    _ => {}
                }
            },
        );
    }
    // The table asks for rows before the end is in view. Start a single read,
    // keeping the existing rows and the scroll position.
    fn more(&mut self, cx: &mut Context<Self>) {
        if self.request.is_some() || self.more_error.is_some() {
            return;
        }
        let Some(r) = &self.results else { return };
        let query = r.query.clone();
        let rows = &self.table.read(cx).delegate().rows;
        // Rows that continue from the last one need only that one.
        let read = if query.continues() {
            rows.last().cloned().into_iter().collect()
        } else {
            rows.clone()
        };
        self.request = self.run(
            cx,
            move |s| s.rows(&query, &read, BATCH),
            |s, result, cx| {
                s.request = None;
                match result {
                    // The index has fewer rows now.
                    Ok(rows) if rows.is_empty() => s.load(cx),
                    Ok(rows) => s.table.update(cx, |t, cx| {
                        t.delegate_mut().rows.extend(rows);
                        cx.notify()
                    }),
                    Err(e) => s.more_error = Some(e),
                }
            },
        );
    }
    fn selected(&self, cx: &App) -> Option<usize> {
        self.table.read(cx).delegate().selected
    }
    fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().selected = Some(row);
            cx.notify()
        });
    }
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.opening = None;
        self.open = None;
        cx.notify()
    }
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.open.is_some() {
            self.close(cx)
        } else if let Some(row) = self.selected(cx) {
            self.show(row, cx)
        }
    }
    /// Finds the transcript line of a row, then hands it to `then`. A row whose
    /// result does not say which event it is has none, and nothing happens.
    fn locate(
        &mut self,
        row: usize,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, EventLine, &mut Context<Self>) + 'static,
    ) {
        let (Some(id), Some(index)) = (
            self.table.read(cx).delegate().event(row),
            self.store.read(cx).index(),
        ) else {
            return;
        };
        self.opening = Some(cx.spawn(async move |this, cx| {
            let line = cx
                .background_executor()
                .spawn(async move { index.lock().ok()?.event_line(id).ok()? })
                .await;
            this.update(cx, |s, cx| {
                if let Some(line) = line {
                    then(s, line, cx)
                }
                cx.notify()
            })
            .ok();
        }));
    }
    fn show(&mut self, row: usize, cx: &mut Context<Self>) {
        self.select(row, cx);
        self.locate(row, cx, |s, line, cx| {
            let at = LineRef {
                file: line.file.as_str().into(),
                line: line.line,
            };
            s.detail.update(cx, |d, cx| d.open(&at, cx));
            s.open = Some(line);
        });
    }
    pub fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let table = self.table.read(cx).delegate();
        if table.event(0).is_none() {
            return;
        }
        let last = table.rows.len() - 1;
        let next = table
            .selected
            .map_or(0, |i| i.saturating_add_signed(by).min(last));
        self.select(next, cx);
        self.table.update(cx, |t, cx| t.scroll_to_row(next, cx));
        if self.open.is_some() {
            self.show(next, cx)
        }
        cx.notify()
    }
    pub fn open_run(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected(cx) else { return };
        self.locate(row, cx, |_, line, cx| {
            nav::go(
                Page::Run {
                    title: line.session.clone(),
                    session_id: line.session,
                    agent: None,
                },
                cx,
            )
        });
    }
    /// The words over the histogram: what the result holds.
    fn matches(r: &Results) -> String {
        let n = format::count(r.summary.rows);
        match r.summary.runs {
            Some(runs) => t!("search.matches", events = n, runs = format::count(runs)),
            None if r.query.totals() => t!("search.total_rows", count = n),
            None => t!("search.events", count = n),
        }
        .to_string()
    }
    /// Why the histogram and the field counts are missing.
    fn unavailable(r: &Results) -> String {
        if r.query.totals() {
            t!("search.no_counts_totals").to_string()
        } else {
            t!("search.no_counts_ts").to_string()
        }
    }
    fn sidebar(&self, r: &Results, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let mut col = div()
            .id("fields")
            .track_scroll(&self.field_scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_h_0();
        if !r.query.has_time() {
            col = col.child(
                div()
                    .py(px(7.))
                    .text_color(t.ink_muted)
                    .child(Self::unavailable(r)),
            );
        }
        for (i, top) in r.counts.iter().enumerate() {
            let Some(top) = top else { continue };
            let name = FACETS[i];
            let all = r.all.as_ref().filter(|a| a.facet == i);
            let values = match all {
                Some(a) => &a.values[..],
                None => &top[..top.len().min(TOP)],
            };
            col = col.child(
                div()
                    .id(("field", i))
                    .py(px(7.))
                    .text(Text::Data)
                    .cursor_pointer()
                    .child(format!("{} {name}", if self.fields[i] { "-" } else { "+" }))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.fields[i] = !s.fields[i];
                        cx.notify()
                    })),
            );
            if self.fields[i] {
                for (j, v) in values.iter().enumerate() {
                    let (val, n) = (v.value.clone(), v.count);
                    // Shown beside the count; the list stays sorted by count.
                    let tokens = (v.output_tokens > 0).then(|| {
                        div().text(Text::Caption).text_color(t.ink_muted).child(
                            t!(
                                "search.output_tokens",
                                tokens = format::compact(v.output_tokens as f64)
                            )
                            .to_string(),
                        )
                    });
                    col = col.child(
                        div()
                            .id(("value", i * (ALL_CAP + 1) + j))
                            .relative()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(px(26.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.soft_hl))
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .bottom_0()
                                    .h(px(2.))
                                    .bg(t.trace)
                                    .w(relative(n as f32 / values[0].count as f32)),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(v.value.clone()))
                            .children(tokens)
                            .child(format::count(n))
                            .on_click(cx.listener(move |s, e: &gpui::ClickEvent, w, cx| {
                                let exclude = e.modifiers().alt;
                                s.bar.update(cx, |b, cx| {
                                    let text = with_filter(&b.text(cx), name, &val, exclude);
                                    b.set_text(text, w, cx);
                                    b.focus(w, cx);
                                    b.submit(cx)
                                })
                            })),
                    );
                }
                if let Some(a) = all
                    && a.distinct > a.values.len() as u64
                {
                    col = col.child(
                        div().text(Text::Caption).text_color(t.ink_muted).child(
                            t!(
                                "search.capped",
                                shown = format::count(a.values.len() as u64),
                                total = format::count(a.distinct)
                            )
                            .to_string(),
                        ),
                    );
                }
                let showing_all = self.show_all == Some(i);
                // Only when the field has more values than the top list shows.
                if top.len() > TOP {
                    let label = if showing_all {
                        t!("search.show_top", count = TOP).to_string()
                    } else {
                        t!("search.show_all").to_string()
                    };
                    col = col.child(
                        div()
                            .id(("show-all", i))
                            .py(px(4.))
                            .text(Text::Caption)
                            .text_color(t.ink_muted)
                            .cursor_pointer()
                            .hover(move |s| s.text_color(t.ink))
                            .child(label)
                            .on_click(cx.listener(move |s, _, _, cx| s.toggle_all(i, cx))),
                    );
                }
            }
        }
        FIELDS
            .sized(panel(t), cx)
            .flex()
            .flex_col()
            .p(px(10.))
            .child(heading(t!("search.fields"), t))
            .when(r.query.has_time(), |d| {
                d.child(
                    div()
                        .text(Text::Caption)
                        .text_color(t.ink_muted)
                        .child(t!("search.filter_hint").to_string()),
                )
            })
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_1()
                    .pr(px(SCROLLBAR_SPACE))
                    .child(col)
                    .child(
                        Scrollbar::vertical(&self.field_scroll)
                            .mode(ScrollbarMode::Always)
                            .viewport_from_layout(),
                    ),
            )
    }
    fn chart(&self, r: &Results, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let body = if !r.query.has_time() {
            div()
                .text_color(t.ink_muted)
                .child(Self::unavailable(r))
                .into_any_element()
        } else if let Some(h) = &r.chart {
            self.bars(h, cx)
        } else {
            div().into_any_element()
        };
        CHART
            .sized(panel(t), cx)
            .flex()
            .flex_col()
            .p(px(10.))
            .gap(px(5.))
            .child(heading(Self::matches(r), t))
            .child(body)
    }
    fn bars(&self, h: &Histogram, cx: &mut Context<Self>) -> AnyElement {
        let t = tokens(cx);
        let max = h.bars.iter().map(|x| x.1).max().unwrap_or(1).max(1);
        let mut plot = div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap(px(1.))
            .border_b_1()
            .border_color(t.rule);
        for (i, (_, n)) in h.bars.iter().enumerate() {
            let mark = self
                .drag
                .is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&i));
            plot = plot.child(
                div()
                    .id(("bin", i))
                    .on_hover(cx.listener(move |s, over: &bool, _, cx| {
                        if *over {
                            s.hover = Some(i)
                        } else if s.hover == Some(i) {
                            s.hover = None
                        }
                        cx.notify()
                    }))
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .cursor_pointer()
                    .bg(if mark { t.soft_hl } else { t.board })
                    .hover(move |s| s.bg(t.soft_tool))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, _, _, cx| {
                            s.drag = Some((i, i));
                            cx.notify()
                        }),
                    )
                    .on_mouse_move(cx.listener(move |s, _, _, cx| {
                        if let Some((_, b)) = &mut s.drag
                            && *b != i
                        {
                            *b = i;
                            cx.notify()
                        }
                    }))
                    .child(
                        div()
                            .bg(t.trace)
                            .h(relative(*n as f32 / max as f32))
                            .min_h(px(if *n > 0 { 2. } else { 0. })),
                    ),
            );
        }
        let shown = self
            .drag
            .or(self.hover.map(|i| (i, i)))
            .and_then(|(a, b)| slice(h, a, b, self.range))
            .or(self.range)
            .or_else(|| slice(h, 0, h.bars.len().saturating_sub(1), None));
        let mut dates = shown.map_or_else(String::new, |(from, to)| {
            format!("{} - {}", format::event_time(from), format::event_time(to))
        });
        if let Some((_, n)) = self.hover.and_then(|i| h.bars.get(i))
            && self.drag.is_none()
        {
            dates.push_str(&format!("   {}", format::count(*n)));
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                plot.on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| {
                        if let Some((a, b)) = s.drag.take()
                            && let Some(h) = s.results.as_ref().and_then(|r| r.chart.as_ref())
                            && let Some(range) = slice(h, a, b, s.range)
                        {
                            s.set_range(Some(range), 3, cx)
                        }
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| {
                        if s.drag.take().is_some() {
                            cx.notify()
                        }
                    }),
                ),
            )
            .child(
                div()
                    .text(Text::Caption)
                    .text_color(t.ink_muted)
                    .child(dates),
            )
            .into_any_element()
    }
    fn rows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let mut table = panel(t).flex().flex_col().flex_1().min_w_0().child(
            div()
                .flex_1()
                .min_h_0()
                .child(DataTable::new(&self.table).bordered(false)),
        );
        if let Some(err) = &self.more_error {
            table = table.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .child(err.clone())
                    .child(button(
                        "retry",
                        t!("search.retry"),
                        ButtonKind::Outline,
                        true,
                        t,
                        cx.listener(|s, _, _, cx| {
                            s.more_error = None;
                            s.more(cx);
                            cx.notify()
                        }),
                    )),
            );
        } else if self.request.is_some() {
            table = table.child(div().px(px(8.)).child(t!("search.loading").to_string()));
        }
        let mut body = div().flex().flex_1().min_h_0().child(table);
        if let Some(line) = &self.open {
            let shown = self.detail.read(cx).shown().is_some();
            let run = div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(space::PANEL_PAD)
                .pt(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text(Text::Caption)
                        .text_color(t.ink_muted)
                        .child(line.session.clone()),
                )
                .child(button(
                    "open-run",
                    t!("common.open_run"),
                    ButtonKind::Outline,
                    true,
                    t,
                    cx.listener(|s, _, _, cx| s.open_run(cx)),
                ));
            let content = if shown {
                div().flex_1().min_h_0().child(self.detail.clone())
            } else {
                div()
                    .p(space::PANEL_PAD)
                    .child(t!("search.missing").to_string())
            };
            body = body.child(DETAIL.gap()).child(
                DETAIL
                    .sized(panel(t), cx)
                    .flex()
                    .flex_col()
                    .child(run)
                    .child(content),
            );
        }
        DETAIL.track(body, px(0.))
    }
}
impl Render for Discover {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let view = cx.entity().downgrade();
        let bar = div()
            .flex()
            .items_center()
            .gap(space::GAP)
            .child(div().flex_1().min_w_0().child(self.bar.clone()))
            .child(segmented(
                "range",
                vec![
                    t!("search.range_week").to_string(),
                    t!("search.range_8_weeks").to_string(),
                    t!("search.range_all").to_string(),
                ],
                self.preset,
                t,
                move |i, _, cx| {
                    view.update(cx, |s, cx| {
                        let now = chrono::Utc::now().timestamp_millis();
                        let range = match i {
                            0 => Some((now - 7 * 86400000, now)),
                            1 => Some((now - 56 * 86400000, now)),
                            _ => None,
                        };
                        s.set_range(range, i, cx)
                    })
                    .ok();
                },
            ))
            .child(button(
                "search",
                t!("search.button"),
                ButtonKind::Primary,
                true,
                t,
                cx.listener(|s, _, w, cx| {
                    s.bar.update(cx, |b, cx| {
                        b.focus(w, cx);
                        b.submit(cx)
                    })
                }),
            ));
        let root = div()
            .size_full()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap(space::GAP)
            .p(space::SIDE)
            .text(Text::Body)
            .text_color(t.ink)
            .child(bar);
        let Some(r) = &self.results else {
            return root.child(
                div()
                    .font_family(CODE_FONT)
                    .flex()
                    .flex_col()
                    .children(self.message.lines().map(|l| div().child(l.to_string()))),
            );
        };
        let main = CHART.track(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(self.chart(r, cx))
                .child(CHART.gap())
                .child(self.rows(cx)),
            px(0.),
        );
        root.child(
            FIELDS.track(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(r, cx))
                    .child(FIELDS.gap())
                    .child(main),
                px(0.),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_either_way_includes_both_bars_inside_the_range() {
        let h = Histogram {
            step: 4,
            bars: vec![(8, 1), (12, 0), (16, 2)],
        };
        assert_eq!(slice(&h, 2, 0, None), Some((8, 19)));
        assert_eq!(slice(&h, 0, 2, Some((10, 17))), Some((10, 17)));
        assert_eq!(slice(&h, 2, 2, None), Some((16, 19)));
        assert_eq!(slice(&h, 0, 3, None), None);
    }

    #[test]
    fn the_sidebar_counts_columns_of_the_table() {
        let q = Query::new("Events", None).unwrap();
        assert!(FACETS.into_iter().all(|f| q.has_field(f)));
    }
}
