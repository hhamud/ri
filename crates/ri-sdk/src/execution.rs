//! Agent-owned execution progress, separate from user-controlled workspace todos.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    Clarifying,
    Working,
    Blocked,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    InProgress,
    Complete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionStep {
    pub title: String,
    pub status: StepStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionPlan {
    pub goal: String,
    pub status: ExecutionStatus,
    /// Progress, focused clarification questions, or the specific blocker.
    pub summary: String,
    pub steps: Vec<ExecutionStep>,
}
impl ExecutionPlan {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.goal.trim().is_empty() {
            return Err("goal must not be empty");
        }
        if self.summary.trim().is_empty() {
            return Err("summary must not be empty");
        }
        if self.steps.iter().any(|s| s.title.trim().is_empty()) {
            return Err("each step needs a nonempty title");
        }
        if matches!(
            self.status,
            ExecutionStatus::Working | ExecutionStatus::Complete
        ) && self.steps.is_empty()
        {
            return Err("working and complete plans require steps");
        }
        if self.status == ExecutionStatus::Complete
            && self.steps.iter().any(|s| s.status != StepStatus::Complete)
        {
            return Err("complete requires all steps to be complete");
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_running_plans_have_no_item_or_text_length_caps() {
        let plan = ExecutionPlan {
            goal: "goal".repeat(1024),
            summary: "progress".repeat(4096),
            status: ExecutionStatus::Working,
            steps: (0..10_000)
                .map(|i| ExecutionStep {
                    title: format!("{i}: {}", "task".repeat(1024)),
                    status: StepStatus::InProgress,
                })
                .collect(),
        };
        assert!(plan.validate().is_ok());
    }
    #[test]
    fn completion_requires_real_checklist_progress() {
        let mut plan = ExecutionPlan {
            goal: "Search".into(),
            summary: "Tests passed".into(),
            status: ExecutionStatus::Complete,
            steps: vec![ExecutionStep {
                title: "Validate".into(),
                status: StepStatus::Pending,
            }],
        };
        assert!(plan.validate().is_err());
        plan.steps[0].status = StepStatus::Complete;
        assert!(plan.validate().is_ok());
        plan.steps.clear();
        assert!(plan.validate().is_err());
        plan.status = ExecutionStatus::Clarifying;
        assert!(plan.validate().is_ok());
    }
}
