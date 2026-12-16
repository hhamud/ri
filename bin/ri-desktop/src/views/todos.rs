use std::collections::BTreeMap;

use chrono::{Duration, NaiveDate};
use gpui::{
    FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    div, prelude::*, px,
};

use crate::callbacks::{ClickHandler, StrHandler};
use crate::components::{ICON_SM, Icon, icon_at};
use crate::state::AppState;
use crate::theme::{FONT_SANS, Theme};

pub struct TodosHandlers {
    pub on_back: ClickHandler,
    pub on_refresh: ClickHandler,
    pub on_filter: StrHandler,
    pub on_toggle_complete: StrHandler,
    pub on_delete: StrHandler,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DueTone {
    Overdue,
    Soon,
}

pub fn parse_due_date(raw: &str) -> Option<NaiveDate> {
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some(date);
    }
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|at| at.date_naive())
}

pub fn due_tone(due_date: Option<&str>, today: NaiveDate) -> Option<DueTone> {
    let due = due_date.and_then(parse_due_date)?;
    if due < today {
        Some(DueTone::Overdue)
    } else if due <= today + Duration::days(3) {
        Some(DueTone::Soon)
    } else {
        None
    }
}

pub fn board_columns(todos: &[ri_sdk::protocol::workspace::TodoData]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for todo in todos {
        if todo.column.is_empty() || seen.iter().any(|c| c == &todo.column) {
            continue;
        }
        seen.push(todo.column.clone());
    }
    seen.sort();
    seen
}

pub fn sort_column_todos<'a>(
    todos: impl Iterator<Item = &'a ri_sdk::protocol::workspace::TodoData>,
) -> Vec<&'a ri_sdk::protocol::workspace::TodoData> {
    let mut ordered: Vec<_> = todos.collect();
    ordered.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then(a.sort_order.total_cmp(&b.sort_order))
            .then(a.title.cmp(&b.title))
            .then(a.id.cmp(&b.id))
    });
    ordered
}

pub fn is_open(todo: &ri_sdk::protocol::workspace::TodoData) -> bool {
    todo.completed_at.is_none() && todo.archived_at.is_none()
}

pub fn children_map(
    todos: &[&ri_sdk::protocol::workspace::TodoData],
) -> BTreeMap<String, Vec<usize>> {
    let mut map: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, todo) in todos.iter().enumerate() {
        if let Some(parent) = &todo.parent_todo_id {
            map.entry(parent.clone()).or_default().push(index);
        }
    }
    map
}

pub fn todos_page(theme: Theme, state: &AppState, handlers: TodosHandlers) -> impl IntoElement {
    let TodosHandlers {
        on_back,
        on_refresh,
        on_filter,
        on_toggle_complete,
        on_delete,
    } = handlers;
    let workspace_name = state
        .active_workspace_id
        .as_deref()
        .and_then(|id| state.workspaces.iter().find(|w| w.id == id))
        .map(|w| w.name.clone())
        .unwrap_or_else(|| "No workspace".into());
    let visible: Vec<_> = state
        .todos
        .iter()
        .filter(|todo| match &state.todo_column {
            Some(column) => &todo.column == column,
            None => true,
        })
        .filter(|todo| todo.archived_at.is_none())
        .collect();
    let open_count = visible.iter().filter(|t| is_open(t)).count();
    let today = chrono::Utc::now().date_naive();
    let due_count = visible
        .iter()
        .filter(|t| is_open(t) && due_tone(t.due_date.as_deref(), today).is_some())
        .count();
    let columns = board_columns(&state.todos);
    let children = children_map(&visible);

    div()
        .id("todos-page")
        .debug_selector(|| "todos-page".into())
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .bg(theme.surface_canvas(state.frost))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("todos-back")
                        .debug_selector(|| "todos-back".into())
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click({
                            let cb = on_back.clone();
                            move |e, w, cx| cb(e, w, cx)
                        })
                        .child(icon_at(Icon::ArrowLeft, ICON_SM, theme.muted_foreground)),
                )
                .child(
                    div()
                        .font_family(FONT_SANS)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Todos")
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(format!("· {workspace_name}")),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format!("{open_count} open · {due_count} due")),
                )
                .child(
                    div()
                        .id("todos-refresh")
                        .debug_selector(|| "todos-refresh".into())
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click(move |e, w, cx| on_refresh(e, w, cx))
                        .child(icon_at(Icon::RefreshCw, ICON_SM, theme.muted_foreground)),
                )
                .ml_auto(),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(filter_chip(
                    theme,
                    "All",
                    state.todo_column.is_none(),
                    on_filter.clone(),
                ))
                .children(columns.iter().map(|column| {
                    filter_chip(
                        theme,
                        column,
                        state.todo_column.as_deref() == Some(column.as_str()),
                        on_filter.clone(),
                    )
                })),
        )
        .when(state.active_workspace_id.is_none(), |el| {
            el.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Pick a workspace to see its todos."),
            )
        })
        .when(!visible.is_empty(), |el| {
            el.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .overflow_hidden()
                    .overflow_y_hidden()
                    .children(
                        (match state.todo_column.as_deref() {
                            Some(column) => vec![column.to_string()],
                            None => columns.clone(),
                        })
                        .into_iter()
                        .map(|column| {
                            let in_column: Vec<usize> = visible
                                .iter()
                                .enumerate()
                                .filter(|(_, todo)| todo.column == column)
                                .map(|(index, _)| index)
                                .collect();
                            let ordered =
                                sort_column_todos(in_column.iter().map(|index| visible[*index]));
                            let root_ids: std::collections::HashSet<String> = ordered
                                .iter()
                                .filter(|todo| todo.parent_todo_id.is_none())
                                .map(|todo| todo.id.clone())
                                .collect();
                            let card_todo = |index: usize, depth: u32| {
                                let todo = &visible[index];
                                let complete = on_toggle_complete.clone();
                                let remove = on_delete.clone();
                                let id = todo.id.clone();
                                let toggle_id = id.clone();
                                let delete_id = id.clone();
                                let tone = due_tone(todo.due_date.as_deref(), today);
                                div()
                                    .id(format!("todo-card-{}", todo.id))
                                    .debug_selector(|| format!("todo-card-{}", todo.id))
                                    .ml(px(12.0 * depth as f32))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .p_2()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.card)
                                    .opacity(if is_open(todo) { 1.0 } else { 0.55 })
                                    .child(
                                        div()
                                            .flex()
                                            .items_start()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .id(format!("todo-toggle-{}", todo.id))
                                                    .debug_selector(|| {
                                                        format!("todo-toggle-{}", todo.id)
                                                    })
                                                    .cursor_pointer()
                                                    .text_color(if is_open(todo) {
                                                        theme.muted_foreground
                                                    } else {
                                                        theme.success
                                                    })
                                                    .hover(|s| s.text_color(theme.foreground))
                                                    .on_click(move |e, w, cx| {
                                                        complete(toggle_id.clone(), e, w, cx)
                                                    })
                                                    .child(if is_open(todo) {
                                                        icon_at(
                                                            Icon::Square,
                                                            ICON_SM,
                                                            theme.muted_foreground,
                                                        )
                                                        .into_any_element()
                                                    } else {
                                                        div()
                                                            .text_sm()
                                                            .child("✓")
                                                            .into_any_element()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .text_sm()
                                                    .when(!is_open(todo), |s| {
                                                        s.line_through().text_color(theme.faint)
                                                    })
                                                    .child(todo.title.clone()),
                                            )
                                            .child(
                                                div()
                                                    .id(format!("todo-delete-{}", todo.id))
                                                    .debug_selector(|| {
                                                        format!("todo-delete-{}", todo.id)
                                                    })
                                                    .cursor_pointer()
                                                    .text_color(theme.faint)
                                                    .hover(|s| s.text_color(theme.destructive))
                                                    .on_click(move |e, w, cx| {
                                                        remove(delete_id.clone(), e, w, cx)
                                                    })
                                                    .child(icon_at(
                                                        Icon::Trash2,
                                                        ICON_SM,
                                                        theme.faint,
                                                    )),
                                            ),
                                    )
                                    .when_some(tone, |el, tone| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .rounded_sm()
                                                .px_1()
                                                .text_color(if tone == DueTone::Overdue {
                                                    theme.destructive
                                                } else {
                                                    theme.warning
                                                })
                                                .child(
                                                    todo.due_date
                                                        .as_deref()
                                                        .unwrap_or_default()
                                                        .to_string(),
                                                ),
                                        )
                                    })
                                    .when(todo.priority != 0, |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("P{}", todo.priority)),
                                        )
                                    })
                            };
                            let mut rows: Vec<gpui::AnyElement> = Vec::new();
                            for todo in ordered.iter() {
                                if todo.parent_todo_id.is_some() {
                                    continue;
                                }
                                let Some(index) = visible.iter().position(|t| t.id == todo.id)
                                else {
                                    continue;
                                };
                                rows.push(card_todo(index, 0).into_any_element());
                                if let Some(kids) = children.get(&todo.id) {
                                    for kid in kids {
                                        if root_ids.contains(&visible[*kid].id) {
                                            continue;
                                        }
                                        rows.push(card_todo(*kid, 1).into_any_element());
                                    }
                                }
                            }
                            div()
                                .id(format!("todo-column-{}", column))
                                .debug_selector(|| format!("todo-column-{}", column))
                                .w(px(280.))
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .px_1()
                                        .child(
                                            div()
                                                .font_family(FONT_SANS)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_sm()
                                                .child(column),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.faint)
                                                .child(format!("{}", ordered.len())),
                                        ),
                                )
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .children(rows)
                                .into_any_element()
                        }),
                    ),
            )
        })
        .when(
            visible.is_empty() && state.active_workspace_id.is_some(),
            |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No todos in this workspace yet."),
                )
            },
        )
        .into_any_element()
}

fn filter_chip(theme: Theme, label: &str, active: bool, on_filter: StrHandler) -> impl IntoElement {
    let label = label.to_string();
    let child_label = label.clone();
    div()
        .id(format!("todo-filter-{}", label))
        .debug_selector(|| format!("todo-filter-{}", label))
        .px_2()
        .py_1()
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .bg(if active { theme.accent } else { theme.muted })
        .text_color(if active {
            theme.accent_foreground
        } else {
            theme.muted_foreground
        })
        .on_click(move |e, w, cx| on_filter(child_label.clone(), e, w, cx))
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ri_sdk::protocol::workspace::TodoData;

    fn todo(id: &str, column: &str) -> TodoData {
        TodoData {
            id: id.into(),
            workspace_id: "w".into(),
            parent_todo_id: None,
            title: id.into(),
            notes: None,
            column: column.into(),
            priority: 0,
            sort_order: 0.0,
            due_date: None,
            session_id: None,
            source_email_id: None,
            links: None,
            sub_todos: None,
            completed_at: None,
            archived_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn columns_come_back_sorted_and_unique() {
        let todos = vec![todo("a", "doing"), todo("b", "backlog"), todo("c", "doing")];
        assert_eq!(board_columns(&todos), vec!["backlog", "doing"]);
    }

    #[test]
    fn priority_wins_then_sort_order_then_title() {
        let mut high = todo("a", "doing");
        high.priority = 2;
        let mut first = todo("b", "doing");
        first.sort_order = 1.0;
        let second = todo("c", "doing");
        let ordered = sort_column_todos(vec![&second, &first, &high].into_iter());
        assert_eq!(
            ordered.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "c", "b"]
        );
    }

    #[test]
    fn due_tone_marks_past_and_imminent() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        assert_eq!(due_tone(Some("2026-12-15"), today), Some(DueTone::Overdue));
        assert_eq!(due_tone(Some("2026-12-18"), today), Some(DueTone::Soon));
        assert_eq!(due_tone(Some("2027-01-01"), today), None);
        assert_eq!(due_tone(None, today), None);
        assert_eq!(due_tone(Some("garbage"), today), None);
    }

    #[test]
    fn completed_and_archived_are_not_open() {
        let mut done = todo("a", "doing");
        done.completed_at = Some("2026-12-16T00:00:00Z".into());
        assert!(!is_open(&done));
        assert!(is_open(&todo("b", "doing")));
    }
}
