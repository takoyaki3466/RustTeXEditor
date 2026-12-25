//! 表の編集。下書きの本文を変えていき、最後にまとめて変更を確認する。

use std::collections::BTreeMap;
use std::ops::Range;

use gpui::{Context, Div, Entity, Window, div, prelude::*, px};
use te_core::document::{Document, Edit};
use te_core::index::{Index, Syntax, is_tabular};
use te_core::table::{self, Align, Change, Table};

use super::Root;
use super::changes::Source;
use super::form::{Edits, Task};
use super::popup::{Body, Popup};
use crate::input::TextInput;
use crate::theme::alpha;
use crate::widgets::{button, input_box, link, segment, segments, source};

pub struct Grid {
    /// 開いたときの表。
    base: String,
    /// 下書きの本文と、その中での表の始まり。
    draft: Document,
    start: usize,
    /// 下書きの、開いたときの長さ。
    length: usize,
    syntax: Syntax,
    table: Table,
    row: usize,
    column: usize,
    pub(super) input: Entity<TextInput>,
}

impl Grid {
    fn read(draft: &Document, syntax: &Syntax, start: usize) -> Option<Table> {
        let index = Index::build(draft, syntax);
        let number = index.environments.iter().position(|e| e.span.start == start)?;
        Some(table::read(draft.text(), &index, number))
    }

    fn open(
        document: &Document,
        syntax: &Syntax,
        span: Range<usize>,
        input: Entity<TextInput>,
    ) -> Option<Self> {
        let (text, encoding) = (document.text().to_owned(), document.encoding());
        let draft = Document::new(text, encoding, document.verbatim().clone());
        Some(Self {
            base: document.text()[span.clone()].to_owned(),
            table: Self::read(&draft, syntax, span.start)?,
            start: span.start,
            length: draft.text().len(),
            draft,
            syntax: syntax.clone(),
            row: 0,
            column: 0,
            input,
        })
    }

    /// 下書きの表。
    fn current(&self) -> &str {
        let end = self.start + self.base.len() + self.draft.text().len() - self.length;
        &self.draft.text()[self.start..end]
    }

    fn look(&self) -> Option<te_core::table::Look> {
        let index = Index::build(&self.draft, &self.syntax);
        super::looks::look_of(self.draft.text(), &index, &self.table)
    }

    pub(super) fn is_filled(&self, cx: &gpui::App) -> bool {
        self.current() != self.base || self.input.read(cx).text().trim() != self.cell()
    }

    fn change(&mut self, change: &Change) -> Result<(), String> {
        match self.table.preview(&self.draft, &self.syntax, change) {
            Ok((edits, _)) => {
                self.draft.apply(edits, "表").map_err(|error| error.to_string())?;
                if let Some(table) = Self::read(&self.draft, &self.syntax, self.start) {
                    self.table = table;
                }
                Ok(())
            }
            Err(message) => Err(message),
        }
    }

    fn cell(&self) -> &str {
        self.table
            .rows
            .get(self.row)
            .and_then(|row| row.cells.get(self.column))
            .map_or("", |c| &c.text)
    }
}

/// カーソルのある表。図表の中なら、その中の最初の表。
pub(super) fn table_at(index: &Index, at: usize) -> Option<usize> {
    let inner = index.environment_at(at);
    index.ancestor(inner, is_tabular).or_else(|| {
        let outer = inner.filter(|number| index.environments[*number].name != "document")?;
        let outer = &index.environments
            [index.ancestor(Some(outer), |name| name.starts_with("table"))?]
        .span;
        (0..index.environments.len()).find(|number| {
            let environment = &index.environments[*number];
            is_tabular(&environment.name)
                && outer.start <= environment.span.start
                && environment.span.end <= outer.end
        })
    })
}

impl Root {
    pub fn edit_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.update(cx, |model, _| model.check());
        let input = cx.new(|cx| TextInput::new("", cx));
        let model = self.model.read(cx);
        let Some(project) = &model.project else { return };
        let (Some(document), Some(index)) =
            (project.document(&model.current), project.index(&model.current))
        else {
            return;
        };
        let Some(number) = table_at(&index, model.cursor) else { return };
        let span = index.environments[number].span.clone();
        let Some(grid) = Grid::open(document, project.syntax(), span.clone(), input.clone()) else {
            return;
        };
        let target = (model.current.clone(), span);
        let text = grid.cell().to_owned();
        input.update(cx, |input, cx| input.set_text(&text, window, cx));
        self.open_popup(Body::Grid(grid), Some(target), cx);
    }

    /// 手を付けていない表は、ソースの変更に合わせて読み直す。
    pub(super) fn reload_grids(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut old = Vec::new();
        for popup in &self.popups {
            let (Body::Grid(grid), Some((file, span))) = (&popup.body, self.target_of(popup, cx))
            else {
                continue;
            };
            let model = self.model.read(cx);
            let Some(project) = &model.project else { continue };
            let Some(document) = project.document(&file) else { continue };
            if document.text()[span.clone()] != grid.base && !grid.is_filled(cx) {
                old.push((
                    popup.id,
                    Grid::open(document, project.syntax(), span, grid.input.clone()),
                ));
            }
        }
        for (id, new) in old {
            let Some(popup) = self.popups.iter_mut().find(|popup| popup.id == id) else { continue };
            let (Body::Grid(grid), Some(mut new)) = (&mut popup.body, new) else { continue };
            new.row = grid.row.min(new.table.rows.len().saturating_sub(1));
            new.column = grid.column.min(new.table.columns.len().saturating_sub(1));
            let text = new.cell().to_owned();
            new.input.update(cx, |input, cx| input.set_text(&text, window, cx));
            *grid = new;
        }
    }

    fn grid(&self) -> Option<&Grid> {
        match &self.active()?.body {
            Body::Grid(grid) => Some(grid),
            _ => None,
        }
    }

    fn grid_mut(&mut self) -> Option<&mut Grid> {
        match &mut self.active_mut()?.body {
            Body::Grid(grid) => Some(grid),
            _ => None,
        }
    }

    /// 下書きを変え、できなければ理由を出す。
    fn change_draft(&mut self, change: &Change) -> bool {
        let Some(grid) = self.grid_mut() else { return false };
        let result = grid.change(change);
        let done = result.is_ok();
        if let Some(popup) = self.active_mut() {
            popup.message = result.err();
        }
        done
    }

    /// 入力中のセルを下書きに入れる。入れられなければ、理由を出してそのまま待つ。
    fn commit_cell(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(grid) = self.grid() else { return false };
        let text = grid.input.read(cx).text().trim().to_owned();
        if !grid.table.is_editable() || text == grid.cell() {
            return true;
        }
        let change = Change::Cell { row: grid.row, column: grid.column, text };
        let done = self.change_draft(&change);
        cx.notify();
        done
    }

    pub fn select_cell(
        &mut self,
        row: usize,
        column: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.commit_cell(cx) {
            return;
        }
        let Some(grid) = self.grid_mut() else { return };
        grid.row = row.min(grid.table.rows.len().saturating_sub(1));
        grid.column = column.min(grid.table.columns.len().saturating_sub(1));
        let (input, text) = (grid.input.clone(), grid.cell().to_owned());
        input.update(cx, |input, cx| input.set_text(&text, window, cx));
        window.focus(&gpui::Focusable::focus_handle(input.read(cx), cx), cx);
        cx.notify();
    }

    /// 隣のセルへ移る。横は、端まで来たら次の行へ続ける。
    pub(super) fn next_cell(
        &mut self,
        down: isize,
        right: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(grid) = self.grid() else { return };
        let columns = grid.table.columns.len().max(1) as isize;
        let at = (grid.row as isize + down) * columns + grid.column as isize + right;
        if (0..grid.table.rows.len() as isize * columns).contains(&at) {
            self.select_cell((at / columns) as usize, (at % columns) as usize, window, cx);
        } else {
            self.commit_cell(cx);
        }
    }

    /// 通し確認用。選んだセルに入れる。
    #[doc(hidden)]
    pub fn fill_cell(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let grid = self.grid().expect("表が出ていない");
        grid.input.update(cx, |input, cx| input.set_text(text, window, cx));
    }

    pub fn change_table(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        if !self.commit_cell(cx) {
            return;
        }
        if self.change_draft(&change) {
            let Some(grid) = self.grid_mut() else { return };
            // 動かした行や列を、選んだままにする。
            match change {
                Change::SwapRows(at) => grid.row = if grid.row == at { at + 1 } else { at },
                Change::SwapColumns(at) => {
                    grid.column = if grid.column == at { at + 1 } else { at }
                }
                Change::InsertRow(at) => grid.row = at,
                Change::InsertColumn(at) => grid.column = at,
                _ => {}
            }
            grid.row = grid.row.min(grid.table.rows.len().saturating_sub(1));
            grid.column = grid.column.min(grid.table.columns.len().saturating_sub(1));
            let (input, text) = (grid.input.clone(), grid.cell().to_owned());
            input.update(cx, |input, cx| input.set_text(&text, window, cx));
        }
        cx.notify();
    }

    pub fn confirm_table(&mut self, cx: &mut Context<Self>) {
        if !self.commit_cell(cx) {
            return;
        }
        self.propose(Source::Body, cx);
    }

    pub(super) fn grid_edits(
        &self,
        popup: &Popup,
        grid: &Grid,
        cx: &gpui::App,
    ) -> Result<Edits, String> {
        let (file, span) = self.target_of(popup, cx).ok_or("対象がソースからなくなりました")?;
        let project = self.model.read(cx).project.as_ref();
        let document = project.and_then(|p| p.document(&file)).ok_or("文書がありません")?;
        let old = &document.text()[span.clone()];
        if old != grid.base {
            return Err("この表のソースが変わりました。閉じて、もう一度開いてください".into());
        }
        let mut edit = difference(old, grid.current());
        if edit.range.is_empty() && edit.text.is_empty() {
            return Err("変えるところはありません".into());
        }
        edit.range = span.start + edit.range.start..span.start + edit.range.end;
        Ok(BTreeMap::from([(file, vec![edit])]))
    }

    /// 表のある所へ移り、題と置き方を開く。
    fn edit_float_of_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.active().and_then(|popup| self.target_of(popup, cx));
        let Some((file, span)) = target else { return };
        self.model.update(cx, |model, cx| model.show(&file, Some(span.start..span.start), cx));
        self.new_form(Task::EditFloat, window, cx);
    }

    pub fn show_width(&mut self, cx: &mut Context<Self>) {
        let target = self.active().and_then(|popup| self.target_of(popup, cx));
        if target.is_some() {
            self.open_popup(Body::Width, target, cx);
        }
    }

    pub(super) fn render_grid(&self, popup: &Popup, grid: &Grid, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let table = &grid.table;
        if let Some(reason) = table.locked {
            return div().px(px(12.)).pb(px(8.)).child(reason);
        }
        let rows = table
            .rows
            .iter()
            .enumerate()
            .map(|(number, row)| {
                div().flex().flex_none().gap(px(2.)).children(
                    (0..table.columns.len().max(row.cells.len())).filter_map(|column| {
                        let cell = row.cells.get(column);
                        let used: usize =
                            row.cells.iter().take(column).map(|c| c.columns).sum::<usize>()
                                + column.saturating_sub(row.cells.len());
                        if used >= table.columns.len() {
                            return None;
                        }
                        let span = cell.map_or(1, |cell| cell.columns) as f32;
                        let on = (number, column) == (grid.row, grid.column);
                        let hover = theme.ink(0.08);
                        let text = cell.map_or(String::new(), |cell| cell.text.clone());
                        Some(
                            div()
                                .id(("cell", number * 1000 + column))
                                .role(gpui::Role::Button)
                                .aria_label(format!("{} 行 {} 列 {text}", number + 1, column + 1))
                                .aria_selected(on)
                                .flex_none()
                                .w(px(108. * span + 2. * (span - 1.)))
                                .h(px(32.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .bg(if on { alpha(theme.accent, 0.20) } else { theme.ink(0.04) })
                                .when(!on, |d| d.hover(move |style| style.bg(hover)))
                                .child(div().min_w_0().truncate().child(source(text)))
                                .on_click(Self::act(popup, cx, move |this, window, cx| {
                                    this.select_cell(number, column, window, cx);
                                })),
                        )
                    }),
                )
            })
            .collect::<Vec<_>>();
        let (row, column) = (grid.row, grid.column);
        let mut serial = 0_usize;
        let mut action = |label: &'static str, change: Option<Change>| {
            serial += 1;
            change.map(|change| {
                button(("table-action", serial), label, false, &theme).on_click(Self::act(
                    popup,
                    cx,
                    move |this, window, cx| this.change_table(change.clone(), window, cx),
                ))
            })
        };
        let (last_row, last_column) =
            (table.rows.len().saturating_sub(1), table.columns.len().saturating_sub(1));
        let row_actions = table.fixed_rows.is_none().then(|| {
            [
                action("上に追加", Some(Change::InsertRow(row))),
                action("下に追加", Some(Change::InsertRow(row + 1))),
                action("上へ", row.checked_sub(1).map(Change::SwapRows)),
                action("下へ", (row < last_row).then_some(Change::SwapRows(row))),
                action("削除", (last_row > 0).then_some(Change::DeleteRow(row))),
            ]
        });
        let column_actions = table.fixed_columns.is_none().then(|| {
            [
                action("左に追加", Some(Change::InsertColumn(column))),
                action("右に追加", Some(Change::InsertColumn(column + 1))),
                action("左へ", column.checked_sub(1).map(Change::SwapColumns)),
                action("右へ", (column < last_column).then_some(Change::SwapColumns(column))),
                action("削除", (last_column > 0).then_some(Change::DeleteColumn(column))),
            ]
        });
        let line = |label: &'static str| {
            div()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(div().flex_none().w(px(48.)).pt(px(6.)).child(label))
        };
        let align = table.columns.get(column).and_then(|column| column.align());
        let aligns = [(Align::Left, "左"), (Align::Center, "中央"), (Align::Right, "右")];
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .children(grid.look().map(|look| self.grid_look(popup, &look, cx)))
            .child(
                div()
                    .id("grid")
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .px(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows),
            )
            .child(
                div()
                    .px(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(line("セル").child(input_box(&grid.input, &theme, cx)))
                    .children(
                        popup.message.clone().map(|e| div().text_color(theme.danger).child(e)),
                    )
                    .child(match row_actions {
                        Some(actions) => line("行").child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .children(actions.into_iter().flatten()),
                        ),
                        None => {
                            line("行").child(div().pt(px(6.)).child(table.fixed_rows.unwrap_or("")))
                        }
                    })
                    .child(match column_actions {
                        Some(actions) => line("列").child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .children(actions.into_iter().flatten()),
                        ),
                        None => line("列")
                            .child(div().pt(px(6.)).child(table.fixed_columns.unwrap_or(""))),
                    })
                    .when(align.is_some(), |d| {
                        d.child(line("配置").child(segments(
                            "aligns",
                            &theme,
                            aligns.iter().position(|(kind, _)| align == Some(*kind)),
                            aligns.into_iter().enumerate().map(|(at, (kind, name))| {
                                segment(("align", at), name, align == Some(kind), &theme).on_click(
                                    Self::act(popup, cx, move |this, window, cx| {
                                        this.change_table(
                                            Change::Align { column, align: kind },
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                            }),
                        )))
                    }),
            )
            .child(
                div()
                    .pl(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(link("float", "題と置き方", &theme).on_click(Self::act(
                        popup,
                        cx,
                        |this, window, cx| this.edit_float_of_grid(window, cx),
                    )))
                    .child(link("width", "幅を収める", &theme).on_click(Self::act(
                        popup,
                        cx,
                        |this, _, cx| this.show_width(cx),
                    )))
                    .child(div().flex_1())
                    .child(button("confirm", "変更を確認", false, &theme).on_click(Self::act(
                        popup,
                        cx,
                        |this, _, cx| this.confirm_table(cx),
                    ))),
            )
    }
}

/// 違う部分だけを置き換える編集。
pub(super) fn difference(old: &str, new: &str) -> Edit {
    let mut start = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let (a, b) = (&old[start..], &new[start..]);
    let mut end = a.bytes().rev().zip(b.bytes().rev()).take_while(|(a, b)| a == b).count();
    while !a.is_char_boundary(a.len() - end) || !b.is_char_boundary(b.len() - end) {
        end -= 1;
    }
    Edit::new(start..old.len() - end, &b[..b.len() - end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn difference_is_exact() {
        for (old, new) in
            [("abc", "abc"), ("あいう", "あえう"), ("aa", "aaa"), ("", "x"), ("表a", "裏a")]
        {
            let edit = difference(old, new);
            let mut result = old.to_owned();
            result.replace_range(edit.range, &edit.text);
            assert_eq!(result, new);
        }
    }
}
