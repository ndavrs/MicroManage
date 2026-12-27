//! The rows of a search, in the columns that the query returns.

use gpui::{
    AnyElement, App, Context, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::table::{Column, TableDelegate, TableState};
use micromanage_core::search::{Cell, ResultColumn, Row, ScalarType};
use rust_i18n::t;

use crate::format;
use crate::theme::{CODE_FONT, space, tokens};

/// What the table asks of the page.
pub enum RowEvent {
    /// A row that opens its line was clicked.
    Clicked(usize),
    /// The end of the rows read so far is near.
    More,
}

impl EventEmitter<RowEvent> for TableState<Rows> {}

#[derive(Default)]
pub struct Rows {
    columns: Vec<ResultColumn>,
    pub rows: Vec<Row>,
    /// Rows in the whole result.
    pub total: u64,
    pub selected: Option<usize>,
}

impl Rows {
    pub fn set(&mut self, columns: &[ResultColumn], rows: Vec<Row>, total: u64) {
        self.columns = columns.to_vec();
        self.rows = rows;
        self.total = total;
        self.selected = None;
    }

    pub fn more(&self) -> bool {
        (self.rows.len() as u64) < self.total
    }

    /// The event behind a row, when the result still says which one it is.
    pub fn event(&self, row: usize) -> Option<i64> {
        self.rows.get(row)?.event
    }
}

/// A column's width, before the user drags it. Text columns that hold whole
/// sentences get more than names.
fn width(c: &ResultColumn) -> f32 {
    let by_type: f32 = match (c.ty, c.name.as_str()) {
        (ScalarType::DateTime, _) => 170.,
        (ScalarType::Dynamic, _) => 380.,
        (ScalarType::String, "text" | "target" | "path") => 380.,
        (ScalarType::String, "kind" | "tool" | "permission" | "is_error" | "version") => 120.,
        (ScalarType::String, _) => 190.,
        _ => 110.,
    };
    // The header must fit.
    by_type.max(c.name.chars().count() as f32 * 9. + 30.)
}

fn is_number(ty: ScalarType) -> bool {
    matches!(
        ty,
        ScalarType::Long | ScalarType::Real | ScalarType::Timespan
    )
}

/// A value in one line. Ids and line numbers are names, not amounts, so they
/// have no separators.
fn text(cell: &Cell, column: &str) -> String {
    match cell {
        Cell::Null => String::new(),
        Cell::Bool(b) => b.to_string(),
        Cell::Long(n) if matches!(column, "id" | "line") => n.to_string(),
        Cell::Long(n) => {
            let sign = if *n < 0 { "-" } else { "" };
            format!("{sign}{}", format::count(n.unsigned_abs()))
        }
        Cell::Real(n) => n.to_string(),
        Cell::Text(s) => format::one_line(s).to_string(),
        Cell::Json(s) => s.clone(),
        Cell::Time(ts) => format::event_time(*ts),
        Cell::Span(micros) => format::span(*micros),
    }
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, i: usize, _: &App) -> Column {
        let c = &self.columns[i];
        // The names are part of the query language, so they are not translated.
        let column = Column::new(i.to_string(), c.name.clone()).width(px(width(c)));
        if is_number(c.ty) {
            column.text_right()
        } else {
            column
        }
    }

    fn has_more(&self, _: &App) -> bool {
        self.more()
    }

    fn load_more(&mut self, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        cx.emit(RowEvent::More);
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .p(space::PANEL_PAD)
            .text_color(tokens(cx).ink)
            .child(t!("search.empty").to_string())
    }

    fn render_tr(
        &mut self,
        i: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<gpui::Div> {
        let t = tokens(cx);
        let row = div().id(("result", i)).border_l_3();
        let row = if self.selected == Some(i) {
            row.border_color(t.fill_hl).bg(t.soft_hl)
        } else {
            row.border_color(gpui::transparent_black())
        };
        // A row without its event does nothing, so it does not look clickable.
        if self.event(i).is_none() {
            return row;
        }
        row.cursor_pointer()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(RowEvent::Clicked(i))))
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let (Some(r), Some(c)) = (self.rows.get(row), self.columns.get(col)) else {
            return div().into_any_element();
        };
        let cell = div()
            .w_full()
            .truncate()
            .text_color(tokens(cx).ink)
            .child(text(&r.cells[col], &c.name));
        let cell: AnyElement = match c.ty {
            ty if is_number(ty) => cell.text_right().into_any_element(),
            // Transcript text, paths and JSON.
            ScalarType::String | ScalarType::Dynamic => {
                cell.font_family(CODE_FONT).into_any_element()
            }
            _ => cell.into_any_element(),
        };
        cell
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_read_as_their_type() {
        for (cell, column, expected) in [
            (Cell::Null, "tool", ""),
            (Cell::Long(-12_345), "n", "-12,345"),
            (Cell::Long(12_345), "id", "12345"),
            (Cell::Real(0.25), "x", "0.25"),
            (Cell::Bool(true), "x", "true"),
            (Cell::Text("\n first \nsecond".into()), "text", "first"),
            (Cell::Json(r#"{"a":1}"#.into()), "input", r#"{"a":1}"#),
            (Cell::Span(3_000_000), "duration", "00:03"),
        ] {
            assert_eq!(text(&cell, column), expected);
        }
    }
}
