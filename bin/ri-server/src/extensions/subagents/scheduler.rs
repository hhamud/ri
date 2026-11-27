use async_trait::async_trait;
use futures::{stream::FuturesUnordered, StreamExt};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Dag {
    pub tasks: Vec<Node>,
    /// Optional simultaneous-child throttle. Omitted starts every ready node as it
    /// unblocks, which is what high-concurrency providers such as DeepSeek accept.
    /// Set it only for providers that meter requests per minute (OpenAI), where an
    /// unthrottled burst fails nodes on HTTP 429.
    pub max_parallel: Option<usize>,
    /// Per-child wall-clock limit (1..900 seconds).
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}
fn default_timeout() -> u64 {
    300
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Node {
    /// Unique task identifier within this graph.
    pub id: String,
    /// Self-contained assignment including context, file ownership, and acceptance criteria.
    pub prompt: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Configured LLM provider name; omitted means the parent's active provider.
    pub provider: Option<String>,
    /// Model ID. Required when selecting a provider, otherwise inherits the active model.
    pub model: Option<String>,
}

impl Dag {
    pub fn validate(&self) -> Result<(), String> {
        if self.tasks.is_empty() {
            return Err("A graph needs at least one task".into());
        }
        if self.max_parallel == Some(0) {
            return Err("max_parallel must be at least 1".into());
        }
        if !(1..=900).contains(&self.timeout_secs) {
            return Err("timeout_secs must be 1..900".into());
        }
        let mut ids = HashSet::new();
        for node in &self.tasks {
            if node.id.trim().is_empty() || node.id.len() > 128 || !ids.insert(node.id.as_str()) {
                return Err("Task IDs must be nonempty, unique, and at most 128 bytes".into());
            }
            if node.prompt.trim().is_empty() || node.prompt.len() > 64_000 {
                return Err("Task prompts must be 1..64000 bytes".into());
            }
            if node.provider.as_ref().is_some_and(|p| p.trim().is_empty())
                || node.model.as_ref().is_some_and(|m| m.trim().is_empty())
                || (node.provider.is_some() && node.model.is_none())
            {
                return Err("Explicit providers require a nonempty provider and model".into());
            }
        }
        for node in &self.tasks {
            let mut deps = HashSet::new();
            for dep in &node.depends_on {
                if dep == &node.id || !ids.contains(dep.as_str()) || !deps.insert(dep) {
                    return Err(format!(
                        "Task {} has a self, unknown, or duplicate dependency",
                        node.id
                    ));
                }
            }
        }
        let mut visited = HashSet::new();
        loop {
            let before = visited.len();
            for node in &self.tasks {
                if node.depends_on.iter().all(|d| visited.contains(d.as_str())) {
                    visited.insert(node.id.as_str());
                }
            }
            if visited.len() == self.tasks.len() {
                return Ok(());
            }
            if visited.len() == before {
                return Err("Task graph contains a cycle".into());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum NodeStatus {
    Completed,
    Failed,
    Blocked,
    Cancelled,
}
impl NodeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct NodeResult {
    pub id: String,
    pub session_id: Option<String>,
    pub status: NodeStatus,
    pub output: String,
}
impl NodeResult {
    fn new(id: &str, status: NodeStatus, output: String) -> Self {
        Self {
            id: id.into(),
            session_id: None,
            status,
            output,
        }
    }
    pub fn completed(id: &str, output: String) -> Self {
        Self::new(id, NodeStatus::Completed, output)
    }
    pub fn failed(id: &str, output: String) -> Self {
        Self::new(id, NodeStatus::Failed, output)
    }
    pub fn cancelled(id: &str) -> Self {
        Self::new(id, NodeStatus::Cancelled, "Cancelled".into())
    }
}

#[async_trait]
pub(super) trait Runner: Sync {
    async fn run(
        &self,
        node: &Node,
        dependencies: Vec<NodeResult>,
        timeout_secs: u64,
    ) -> NodeResult;
}

/// Execute only validated DAGs. A completed node immediately unlocks successors;
/// unrelated slow nodes never impose a level/barrier on the critical path.
///
/// Every terminal node is also published on `progress` as soon as it is known,
/// so a supervisor can record output while the rest of the graph is still
/// running instead of after the fact.
pub(super) async fn run(
    graph: &Dag,
    runner: &impl Runner,
    cancel: &CancellationToken,
    progress: &mpsc::UnboundedSender<NodeResult>,
) -> Vec<NodeResult> {
    let mut results: HashMap<String, NodeResult> = HashMap::new();
    let mut started = HashSet::new();
    let mut active = FuturesUnordered::new();
    while results.len() < graph.tasks.len() {
        for node in &graph.tasks {
            if started.contains(&node.id) || results.contains_key(&node.id) {
                continue;
            }
            if cancel.is_cancelled() {
                let result = NodeResult::cancelled(&node.id);
                let _ = progress.send(result.clone());
                results.insert(node.id.clone(), result);
            } else if node.depends_on.iter().any(|d| {
                results
                    .get(d)
                    .is_some_and(|r| r.status != NodeStatus::Completed)
            }) {
                let result = NodeResult::new(
                    &node.id,
                    NodeStatus::Blocked,
                    "A dependency did not complete successfully".into(),
                );
                let _ = progress.send(result.clone());
                results.insert(node.id.clone(), result);
            } else if active.len() < graph.max_parallel.unwrap_or(usize::MAX)
                && node.depends_on.iter().all(|d| results.contains_key(d))
            {
                started.insert(node.id.clone());
                let dependencies = node.depends_on.iter().map(|d| results[d].clone()).collect();
                active.push(runner.run(node, dependencies, graph.timeout_secs));
            }
        }
        if let Some(result) = active.next().await {
            // A closed receiver only means nobody is supervising any more; the
            // graph still has to finish for its own sake.
            let _ = progress.send(result.clone());
            results.insert(result.id.clone(), result);
        } else if results.len() < graph.tasks.len() {
            // Blocking can propagate backwards through input order; rescan.
            continue;
        }
    }
    graph
        .tasks
        .iter()
        .map(|n| {
            results
                .remove(&n.id)
                .expect("validated DAG finishes every node")
        })
        .collect()
}

/// Drive a graph on a detached task and hand the caller its completion stream.
///
/// The tool that starts a run must not keep its caller alive for the graph, so
/// the graph owns itself here: `progress` closes when every node has reported,
/// which is the only signal a supervisor needs to know the run is over.
pub(super) fn spawn(
    graph: Dag,
    runner: impl Runner + Send + 'static,
    cancel: CancellationToken,
    progress: mpsc::UnboundedSender<NodeResult>,
) -> tokio::task::JoinHandle<Vec<NodeResult>> {
    tokio::spawn(async move { run(&graph, &runner, &cancel, &progress).await })
}

#[cfg(test)]
// Test fixtures are literal provider JSON; the production paths stay typed.
#[allow(clippy::disallowed_types)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };
    use std::time::Duration;

    fn graph(tasks: serde_json::Value) -> Dag {
        serde_json::from_value(serde_json::json!({"tasks": tasks})).unwrap()
    }

    /// Every node must reach `progress`; the tests that ignore the stream still
    /// assert that nothing panics when the receiver is dropped immediately.
    fn sink() -> mpsc::UnboundedSender<NodeResult> {
        mpsc::unbounded_channel().0
    }

    #[test]
    fn validates_graphs_before_execution() {
        let valid = graph(serde_json::json!([
            {"id":"join", "prompt":"join", "depends_on":["a","b"]},
            {"id":"a", "prompt":"a"}, {"id":"b", "prompt":"b"}
        ]));
        assert!(valid.validate().is_ok());
        for tasks in [
            serde_json::json!([]),
            serde_json::json!([{"id":"a","prompt":"a"},{"id":"a","prompt":"b"}]),
            serde_json::json!([{"id":"a","prompt":"a","depends_on":["missing"]}]),
            serde_json::json!([{"id":"a","prompt":"a","depends_on":["a"]}]),
            serde_json::json!([{"id":"a","prompt":"a","depends_on":["b"]},{"id":"b","prompt":"b","depends_on":["a"]}]),
            serde_json::json!([{"id":"a","prompt":"a","depends_on":["b","b"]},{"id":"b","prompt":"b"}]),
            serde_json::json!([{"id":"a","prompt":" "}]),
            serde_json::json!([{"id":"a","prompt":"a","provider":"other"}]),
            serde_json::json!([{"id":"a","prompt":"a","model":" "}]),
        ] {
            assert!(graph(tasks.clone()).validate().is_err(), "{tasks}");
        }
        let mut valid = valid;
        valid.max_parallel = Some(0);
        assert!(valid.validate().is_err());
        valid.max_parallel = Some(512);
        assert!(valid.validate().is_ok());
        valid.timeout_secs = 0;
        assert!(valid.validate().is_err());
        valid.timeout_secs = 901;
        assert!(valid.validate().is_err());
        valid.timeout_secs = 1;
    }

    #[test]
    fn task_and_parallelism_counts_are_unbounded() {
        let mut graph = graph(serde_json::json!([]));
        graph.tasks = (0..500)
            .map(|i| Node {
                id: i.to_string(),
                prompt: "x".into(),
                depends_on: vec![],
                provider: None,
                model: None,
            })
            .collect();
        graph.validate().unwrap();
        assert!(graph.max_parallel.is_none());
        graph.max_parallel = Some(usize::MAX);
        graph.validate().unwrap();
    }

    #[derive(Default)]
    struct Mock {
        active: AtomicUsize,
        peak: AtomicUsize,
        events: Mutex<Vec<String>>,
        cancel: Option<CancellationToken>,
    }
    #[async_trait]
    impl Runner for Mock {
        async fn run(&self, node: &Node, deps: Vec<NodeResult>, _: u64) -> NodeResult {
            for dep in deps {
                assert_eq!(dep.output, format!("result:{}", dep.id));
            }
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            self.events
                .lock()
                .unwrap()
                .push(format!("start:{}", node.id));
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
            tokio::time::sleep(Duration::from_millis(if node.id == "slow" {
                60
            } else {
                5
            }))
            .await;
            self.events.lock().unwrap().push(format!("end:{}", node.id));
            self.active.fetch_sub(1, Ordering::SeqCst);
            if node.id == "fail" {
                NodeResult::failed(&node.id, "failure".into())
            } else {
                NodeResult::completed(&node.id, format!("result:{}", node.id))
            }
        }
    }

    #[tokio::test]
    async fn concurrent_roots_unlock_dependents_without_level_barriers() {
        let graph = graph(serde_json::json!([
            {"id":"slow","prompt":"slow"}, {"id":"fast","prompt":"fast"},
            {"id":"child","prompt":"child","depends_on":["fast"]},
            {"id":"join","prompt":"join","depends_on":["child","slow"]}
        ]));
        graph.validate().unwrap();
        let mock = Mock::default();
        let results = run(&graph, &mock, &CancellationToken::new(), &sink()).await;
        assert_eq!(
            results.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["slow", "fast", "child", "join"]
        );
        assert!(results.iter().all(|r| r.status == NodeStatus::Completed));
        assert!(mock.peak.load(Ordering::SeqCst) >= 2);
        let events = mock.events.lock().unwrap();
        let at = |s| events.iter().position(|e| e == s).unwrap();
        assert!(at("end:fast") < at("start:child"));
        assert!(at("start:child") < at("end:slow"));
        assert!(at("end:slow") < at("start:join"));
    }

    #[tokio::test]
    async fn failures_block_transitively_but_do_not_stop_independent_work() {
        let graph = graph(serde_json::json!([
            {"id":"grandchild","prompt":"x","depends_on":["child"]},
            {"id":"child","prompt":"x","depends_on":["fail"]},
            {"id":"fail","prompt":"x"}, {"id":"other","prompt":"x"}
        ]));
        let mock = Mock::default();
        let results = run(&graph, &mock, &CancellationToken::new(), &sink()).await;
        assert_eq!(
            results.iter().map(|r| r.status).collect::<Vec<_>>(),
            [
                NodeStatus::Blocked,
                NodeStatus::Blocked,
                NodeStatus::Failed,
                NodeStatus::Completed
            ]
        );
        assert_eq!(mock.events.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn respects_concurrency_and_cancellation() {
        let mut graph = graph(serde_json::json!([
            {"id":"a","prompt":"x"}, {"id":"b","prompt":"x"}, {"id":"c","prompt":"x"}
        ]));
        graph.max_parallel = Some(1);
        let mock = Mock::default();
        run(&graph, &mock, &CancellationToken::new(), &sink()).await;
        assert_eq!(mock.peak.load(Ordering::SeqCst), 1);
        graph.max_parallel = None;
        let mock = Mock::default();
        run(&graph, &mock, &CancellationToken::new(), &sink()).await;
        assert_eq!(mock.peak.load(Ordering::SeqCst), 3);
        graph.max_parallel = Some(1);
        let token = CancellationToken::new();
        let mock = Mock {
            cancel: Some(token.clone()),
            ..Mock::default()
        };
        let results = run(&graph, &mock, &token, &sink()).await;
        assert_eq!(results[1].status, NodeStatus::Cancelled);
        assert_eq!(results[2].status, NodeStatus::Cancelled);
        assert_eq!(mock.events.lock().unwrap().len(), 2);
        let mock = Mock::default();
        let results = run(&graph, &mock, &token, &sink()).await;
        assert!(results.iter().all(|r| r.status == NodeStatus::Cancelled));
        assert!(mock.events.lock().unwrap().is_empty());
    }

    #[test]
    fn output_is_returned_in_full() {
        let output = format!("{}🦀 tail", "🦀".repeat(200_000));
        let result = NodeResult::completed("a", output.clone());
        assert_eq!(result.output, output);
    }
}
