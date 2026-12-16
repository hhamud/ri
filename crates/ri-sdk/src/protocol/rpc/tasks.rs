//! Kanban task board protocol for the proactive orchestrator (issue #29, M1).
//!
//! Tasks flow through board columns
//! `backlog -> categorised -> queued -> in_progress -> review -> done/failed`.
//! Mutating tasks are expected to stop at `review` until a human signs off;
//! `done` and `failed` are terminal except for an explicit retry back into
//! `queued`/`backlog`/`in_progress`. This milestone ships the wire types,
//! the RPC method definitions and round-trip properties; the durable store
//! lives in `ri-session` and the server dispatches these methods over JSON-RPC.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Method, MethodSchema};

/// One Kanban column. Wire form is snake_case to match the design sketch.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TaskColumn {
    Backlog,
    Categorised,
    Queued,
    InProgress,
    Review,
    Done,
    Failed,
}

impl TaskColumn {
    /// Every column, for exhaustive checks (schemas, tests).
    pub const ALL: [TaskColumn; 7] = [
        TaskColumn::Backlog,
        TaskColumn::Categorised,
        TaskColumn::Queued,
        TaskColumn::InProgress,
        TaskColumn::Review,
        TaskColumn::Done,
        TaskColumn::Failed,
    ];

    /// Terminal columns: nothing leaves them except an explicit retry, which
    /// `can_transition_to` still allows from `failed`.
    pub fn is_terminal(&self) -> bool {
        matches!(self, TaskColumn::Done | TaskColumn::Failed)
    }

    /// The legal board transitions. Everything not listed here is rejected.
    pub fn can_transition_to(&self, to: TaskColumn) -> bool {
        use TaskColumn::*;
        matches!(
            (self, to),
            (Backlog, Categorised)
                | (Backlog, Failed)
                | (Categorised, Queued)
                | (Categorised, Backlog)
                | (Queued, InProgress)
                | (Queued, Backlog)
                | (Queued, Failed)
                | (InProgress, Review)
                | (InProgress, Failed)
                | (InProgress, Queued)
                | (Review, Done)
                | (Review, InProgress)
                | (Review, Failed)
                | (Failed, Queued)
                | (Failed, Backlog)
                | (Failed, InProgress)
        )
    }
}

/// One subagent-sized step of a task's decomposition (filled by the
/// categorisation pass in M3; the board carries it from M1 onward).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskStep {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub done: bool,
}

/// A task as stored on the board. `session_id` is the owning session the task
/// belongs to; `source_message` links the intake provenance (e.g. a message id).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct TaskRecord {
    pub task_id: String,
    pub session_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub column: TaskColumn,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_message: Option<String>,
    #[serde(default)]
    pub steps: Vec<TaskStep>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateTaskParams {
    pub session_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_message: Option<String>,
    /// Column to start in; defaults to `backlog`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_column: Option<TaskColumn>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateTaskResult {
    pub task: TaskRecord,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListTasksParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<TaskColumn>,
    /// Maximum number of tasks returned; server-side default and cap apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ListTasksResult {
    pub tasks: Vec<TaskRecord>,
}

/// Field patch for a task. Every field is optional; `None` means "leave
/// unchanged" (clearing `description`/`category` is not part of this milestone).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateTaskParams {
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<TaskStep>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UpdateTaskResult {
    pub task: TaskRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransitionTaskParams {
    pub task_id: String,
    pub to_column: TaskColumn,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TransitionTaskResult {
    pub task: TaskRecord,
}

macro_rules! method {
    ($name:ident, $wire:literal, $params:ty, $output:ty) => {
        pub struct $name;
        impl Method for $name {
            const NAME: &'static str = $wire;
            type Params = $params;
            type Output = $output;
        }
    };
}

method!(
    CreateTask,
    "tasks.create",
    CreateTaskParams,
    CreateTaskResult
);
method!(ListTasks, "tasks.list", ListTasksParams, ListTasksResult);
method!(
    UpdateTask,
    "tasks.update",
    UpdateTaskParams,
    UpdateTaskResult
);
method!(
    TransitionTask,
    "tasks.transition",
    TransitionTaskParams,
    TransitionTaskResult
);

pub fn app_task_method_schemas() -> Vec<MethodSchema> {
    fn schema<M: Method>() -> MethodSchema {
        MethodSchema {
            name: M::NAME.to_string(),
            params: schemars::schema_for!(M::Params),
            result: schemars::schema_for!(M::Output),
        }
    }
    vec![
        schema::<CreateTask>(),
        schema::<ListTasks>(),
        schema::<UpdateTask>(),
        schema::<TransitionTask>(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::strategy::Strategy;

    fn task_record() -> impl Strategy<Value = TaskRecord> {
        (
            "[a-z0-9-]{1,20}",
            "[a-z0-9-]{1,20}",
            any::<String>(),
            proptest::option::of(any::<String>()),
            (0..TaskColumn::ALL.len()).prop_map(|i| TaskColumn::ALL[i]),
            proptest::option::of("[a-z]{1,12}"),
            any::<i32>(),
            proptest::option::of("[0-9a-f]{1,16}"),
            proptest::collection::vec(("[a-z0-9]{1,8}", any::<String>(), any::<bool>()), 0..4),
            "[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9:]{8}",
            "[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9:]{8}",
        )
            .prop_map(
                |(
                    task_id,
                    session_id,
                    title,
                    description,
                    column,
                    category,
                    priority,
                    source_message,
                    steps,
                    created_at,
                    updated_at,
                )| TaskRecord {
                    task_id,
                    session_id,
                    title,
                    description,
                    column,
                    category,
                    priority,
                    source_message,
                    steps: steps
                        .into_iter()
                        .map(|(id, title, done)| TaskStep { id, title, done })
                        .collect(),
                    created_at,
                    updated_at,
                },
            )
    }

    proptest! {
        #[test]
        fn task_records_round_trip_through_json(record in task_record()) {
            let wire = serde_json::to_string(&record).unwrap();
            let decoded: TaskRecord = serde_json::from_str(&wire).unwrap();
            prop_assert_eq!(decoded, record);
        }

        #[test]
        fn create_params_round_trip(
            session_id in any::<String>(),
            title in any::<String>(),
            description in proptest::option::of(any::<String>()),
            source_message in proptest::option::of(any::<String>()),
            initial_column in proptest::option::of((0..TaskColumn::ALL.len()).prop_map(|i| TaskColumn::ALL[i])),
        ) {
            let params = CreateTaskParams {
                session_id: session_id.clone(),
                title: title.clone(),
                description: description.clone(),
                source_message: source_message.clone(),
                initial_column,
            };
            let wire = serde_json::to_value(&params).unwrap();
            prop_assert_eq!(&wire["session_id"], &serde_json::to_value(&session_id).unwrap());
            prop_assert_eq!(&wire["title"], &serde_json::to_value(&title).unwrap());
            let decoded: CreateTaskParams = serde_json::from_value(wire).unwrap();
            prop_assert_eq!(decoded.session_id, session_id);
            prop_assert_eq!(decoded.title, title);
            prop_assert_eq!(decoded.description, description);
            prop_assert_eq!(decoded.source_message, source_message);
            prop_assert_eq!(decoded.initial_column, initial_column);
        }

        #[test]
        fn update_params_round_trip(
            task_id in any::<String>(),
            title in proptest::option::of(any::<String>()),
            priority in proptest::option::of(any::<i32>()),
        ) {
            let params = UpdateTaskParams {
                task_id: task_id.clone(),
                title: title.clone(),
                priority,
                ..Default::default()
            };
            let wire = serde_json::to_string(&params).unwrap();
            let decoded: UpdateTaskParams = serde_json::from_str(&wire).unwrap();
            prop_assert_eq!(decoded.task_id, task_id);
            prop_assert_eq!(decoded.title, title);
            prop_assert_eq!(decoded.priority, priority);
            prop_assert_eq!(decoded.description, None);
            prop_assert_eq!(decoded.category, None);
            prop_assert_eq!(decoded.steps, None);
        }

        #[test]
        fn transition_params_round_trip(
            task_id in any::<String>(),
            to_column in (0..TaskColumn::ALL.len()).prop_map(|i| TaskColumn::ALL[i]),
        ) {
            let params = TransitionTaskParams { task_id: task_id.clone(), to_column };
            let wire = serde_json::to_string(&params).unwrap();
            let decoded: TransitionTaskParams = serde_json::from_str(&wire).unwrap();
            prop_assert_eq!(decoded.task_id, task_id);
            prop_assert_eq!(decoded.to_column, to_column);
        }

        #[test]
        fn list_params_omit_unset_filters(
            session_id in proptest::option::of(any::<String>()),
            column in proptest::option::of((0..TaskColumn::ALL.len()).prop_map(|i| TaskColumn::ALL[i])),
            limit in proptest::option::of(any::<u32>()),
        ) {
            let params = ListTasksParams { session_id: session_id.clone(), column, limit };
            let wire = serde_json::to_string(&params).unwrap();
            let decoded: ListTasksParams = serde_json::from_str(&wire).unwrap();
            prop_assert_eq!(decoded.session_id, session_id);
            prop_assert_eq!(decoded.column, column);
            prop_assert_eq!(decoded.limit, limit);
        }

        #[test]
        fn omitted_create_options_default_to_none(initial_column in proptest::option::of(any::<bool>())) {
            let raw = r#"{"session_id":"s","title":"t"}"#.to_string();
            let _ = initial_column;
            let decoded: CreateTaskParams = serde_json::from_str(&raw).unwrap();
            prop_assert_eq!(decoded.description, None);
            prop_assert_eq!(decoded.source_message, None);
            prop_assert_eq!(decoded.initial_column, None);
        }

        #[test]
        fn task_methods_reject_unknown_parameters(field in "extra_[a-z]{1,20}") {
            let create = format!(r#"{{"session_id":"s","title":"t","{field}":1}}"#);
            prop_assert!(serde_json::from_str::<CreateTaskParams>(&create).is_err());
            let update = format!(r#"{{"task_id":"t","{field}":1}}"#);
            prop_assert!(serde_json::from_str::<UpdateTaskParams>(&update).is_err());
            let transition = format!(r#"{{"task_id":"t","to_column":"done","{field}":1}}"#);
            prop_assert!(serde_json::from_str::<TransitionTaskParams>(&transition).is_err());
            let list = format!(r#"{{"{field}":1}}"#);
            prop_assert!(serde_json::from_str::<ListTasksParams>(&list).is_err());
        }
    }

    #[test]
    fn transition_matrix_is_closed_and_reflexivity_free() {
        for from in TaskColumn::ALL {
            for to in TaskColumn::ALL {
                assert!(
                    from != to || !from.can_transition_to(to),
                    "{from:?} must not transition to itself"
                );
            }
        }
        for column in [TaskColumn::Done] {
            for to in TaskColumn::ALL {
                assert!(!column.can_transition_to(to), "done is terminal");
            }
        }
        // The happy path the orchestrator relies on is fully walkable.
        let path = [
            TaskColumn::Backlog,
            TaskColumn::Categorised,
            TaskColumn::Queued,
            TaskColumn::InProgress,
            TaskColumn::Review,
            TaskColumn::Done,
        ];
        for window in path.windows(2) {
            assert!(
                window[0].can_transition_to(window[1]),
                "{:?} -> {:?} must be allowed",
                window[0],
                window[1]
            );
        }
    }

    #[test]
    fn task_method_schemas_are_advertised() {
        let schemas = app_task_method_schemas();
        let names: Vec<&str> = schemas.iter().map(|schema| schema.name.as_str()).collect();
        assert_eq!(
            names,
            [
                CreateTask::NAME,
                ListTasks::NAME,
                UpdateTask::NAME,
                TransitionTask::NAME
            ]
        );
    }
}
