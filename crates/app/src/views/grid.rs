//! 表の編集。下書きの本文を変えていき、最後にまとめて変更を確認する。

use std::collections::BTreeMap;

use gpui::{Context, Div, Entity, Window, div, prelude::*, px};
use te_core::document::{Document, Edit};
use te_core::index::{Index, Syntax, is_tabular};
use te_core::table::{self, Align, Change, Table};

use super::changes::Proposal;
use super::form::Task;
use super::{Root, Side};
use crate::input::TextInput;
use crate::theme::alpha;
use crate::widgets::{button, input_box, link, segment, segments, source};

pub struct Grid {
    file: String,
    revision: u64,
    /// 元の本文での、表の環境の番号と始まり。
    pub(super) number: usize,
    start: usize,
    draft: Document,
    syntax: Syntax,
    table: Table,
    row: usize,
    column: usize,
    input: Entity<TextInput>,
    error: Option<String>,
}

impl Grid {
    fn read(draft: &Document, syntax: &Syntax, start: usize) -> Option<Table> {
        let index = Index::build(draft, syntax);
        let number = index.environments.iter().position(|e| e.span.start == start)?;
        Some(table::read(draft.text(), &index, number))
    }

    fn change(&mut self, change: &Change) -> bool {
        match self.table.preview(&self.draft, &self.syntax, change) {
            Ok((edits, _)) => {
                let done = self.draft.apply(edits, "表").is_ok();
                if let Some(table) = Self::read(&self.draft, &self.syntax, self.start) {
                    self.table = table;
                }
                self.error = None;
                done
            }
            Err(message) => {
                self.error = Some(message);
                false
            }
        }
    }

    pub(super) fn width_side(&self) -> Side {
        Side::Width(self.file.clone(), self.number, self.revision)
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
        let table = table::read(document.text(), &index, number);
        let draft = Document::new(
            document.text().to_owned(),
            document.encoding(),
            document.verbatim().clone(),
        );
        let grid = Grid {
            file: model.current.clone(),
            revision: document.revision(),
            number,
            start: table.span.start,
            draft,
            syntax: project.syntax().clone(),
            table,
            row: 0,
            column: 0,
            input: input.clone(),
            error: None,
        };
        let text = grid.cell().to_owned();
        input.update(cx, |input, cx| input.set_text(&text, window, cx));
        self.go_to(Side::Grid(grid), cx);
    }

    /// 入力中のセルを下書きに入れる。入れられなければ、理由を出してそのまま待つ。
    fn commit_cell(&mut self, cx: &mut Context<Self>) -> bool {
        let Side::Grid(grid) = &mut self.side else { return false };
        let text = grid.input.read(cx).text().trim().to_owned();
        if !grid.table.is_editable() || text == grid.cell() {
            return true;
        }
        let change = Change::Cell { row: grid.row, column: grid.column, text };
        let done = grid.change(&change);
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
        let Side::Grid(grid) = &mut self.side else { return };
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
        let Side::Grid(grid) = &self.side else { return };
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
        let Side::Grid(grid) = &self.side else { panic!("表が出ていない") };
        grid.input.update(cx, |input, cx| input.set_text(text, window, cx));
    }

    pub fn change_table(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        if !self.commit_cell(cx) {
            return;
        }
        let Side::Grid(grid) = &mut self.side else { return };
        if grid.change(&change) {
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
        let Side::Grid(grid) = &mut self.side else { return };
        let model = self.model.read(cx);
        let Some(document) = model.project.as_ref().and_then(|p| p.document(&grid.file)) else {
            return;
        };
        let (old, new) = (document.text(), grid.draft.text());
        if document.revision() != grid.revision {
            grid.error = Some("ソースが変わりました。もう一度開いてください".into());
        } else if old == new {
            grid.error = Some("変えるところはありません".into());
        } else {
            let edits = BTreeMap::from([(grid.file.clone(), vec![difference(old, new)])]);
            return self.propose(Proposal::new("表を編集".into(), edits), true, cx);
        }
        cx.notify();
    }

    pub(super) fn render_grid(&self, grid: &Grid, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let table = &grid.table;
        if let Some(reason) = table.locked {
            return self.panel("表", cx).child(div().px(px(12.)).child(reason));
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
                                .on_click(cx.listener(move |this, _, window, cx| {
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
                button(("table-action", serial), label, false, &theme).on_click(cx.listener(
                    move |this, _, window, cx| this.change_table(change.clone(), window, cx),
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
        let number = grid.number;
        let (file, revision) = (grid.file.clone(), grid.revision);
        self.panel("表を編集", cx)
            .child(
                div()
                    .id("grid")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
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
                    .children(grid.error.clone().map(|e| div().text_color(theme.danger).child(e)))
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
                        d.child(line("配置").child(segments(&theme).children(
                            aligns.into_iter().enumerate().map(|(at, (kind, name))| {
                                segment(("align", at), name, align == Some(kind), &theme).on_click(
                                    cx.listener(move |this, _, window, cx| {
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
                    .child(link("float", "題と置き方", &theme).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.new_form(Task::EditFloat, window, cx);
                        },
                    )))
                    .child(link("width", "幅を収める", &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.go_to(Side::Width(file.clone(), number, revision), cx);
                        },
                    )))
                    .child(div().flex_1())
                    .child(
                        button("confirm", "変更を確認", true, &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_table(cx))),
                    ),
            )
    }
}

/// 違う部分だけを置き換える編集。
fn difference(old: &str, new: &str) -> Edit {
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
