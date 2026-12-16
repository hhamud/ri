use super::*;

const TODOS_FRESH_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

impl RiApp {
    pub(super) fn open_todos(&mut self, _: &OpenTodos, _: &mut Window, cx: &mut Context<Self>) {
        self.dispatch(
            ChatAction::SetPage {
                page: AppPage::Todos,
            },
            cx,
        );
        self.refresh_todos(cx);
    }

    pub(super) fn refresh_todos(&mut self, cx: &mut Context<Self>) {
        let Some(workspace_id) = self.state.active_workspace_id.clone() else {
            return;
        };
        self.todos_requested = Some((workspace_id.clone(), std::time::Instant::now()));
        self.transport.send(ClientMessage::TodoAction {
            action: TodoActionPayload::ListTodos { workspace_id },
        });
        cx.notify();
    }

    pub(super) fn maybe_refresh_todos(&mut self, cx: &mut Context<Self>) {
        if self.state.page != AppPage::Todos {
            return;
        }
        let Some(workspace_id) = self.state.active_workspace_id.clone() else {
            return;
        };
        if self.state.todos_workspace.as_deref() == Some(workspace_id.as_str()) {
            return;
        }
        let fresh = self.todos_requested.as_ref().is_some_and(|(id, at)| {
            *id == workspace_id
                && std::time::Instant::now().saturating_duration_since(*at) < TODOS_FRESH_WINDOW
        });
        if !fresh {
            self.refresh_todos(cx);
        }
    }

    pub(super) fn send_todo_action(&mut self, action: TodoActionPayload, cx: &mut Context<Self>) {
        self.transport.send(ClientMessage::TodoAction { action });
        cx.notify();
    }

    pub(super) fn toggle_todo_complete(
        &mut self,
        todo_id: String,
        completed: bool,
        cx: &mut Context<Self>,
    ) {
        self.send_todo_action(TodoActionPayload::CompleteTodo { todo_id, completed }, cx);
    }

    pub(super) fn delete_todo(&mut self, todo_id: String, cx: &mut Context<Self>) {
        self.send_todo_action(
            TodoActionPayload::DeleteTodo {
                todo_id,
                confirmed: true,
            },
            cx,
        );
    }

    pub(super) fn set_todo_column(&mut self, column: Option<String>, cx: &mut Context<Self>) {
        self.dispatch(ChatAction::SetTodoColumn { column }, cx);
    }
}
