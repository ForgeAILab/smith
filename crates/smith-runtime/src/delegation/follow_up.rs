use super::*;
use agent_runtime::delegation::{ChildSteerRejection, ChildSteerRejectionReason as Refusal};
use agent_runtime_core::ids::ChildId;
use agent_runtime_core::steer::{SteerRejection, SteerRejectionReason};

/// How a child accepted a `follow_up`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpDelivery {
    /// The same child started another task.
    NewTask,
    /// The current task accepted a message for its next step.
    RunningTask,
}

impl SmithDelegation {
    /// Uses the same delivery and timer policy as the model-facing `agent` tool.
    pub async fn follow_up(
        &self,
        child: &ChildId,
        input: UserInput,
    ) -> Result<FollowUpDelivery, RuntimeError> {
        let coordinator = self
            .coordinator()
            .ok_or_else(|| RuntimeError::config("delegation is not wired for this session"))?;
        follow_up_child(coordinator, &self.wait_timers, child, input).await
    }
}

pub(super) async fn follow_up_child(
    coordinator: &DelegationCoordinator,
    timers: &AgentWaitTimers,
    child: &ChildId,
    input: UserInput,
) -> Result<FollowUpDelivery, RuntimeError> {
    // Avoid a redundant steering approval for an idle child. The coordinator
    // still authorizes and checks the actual state at each admission.
    let input = if coordinator
        .status(child)
        .is_ok_and(|s| s.state == ChildState::Idle)
    {
        input
    } else {
        match coordinator.steer(child, input).await {
            Ok(_) => return Ok(FollowUpDelivery::RunningTask),
            Err(rejection) => fallback_input(child, rejection)?,
        }
    };
    coordinator.follow_up(child, input).await?;
    timers.task_restarted(child.as_str());
    Ok(FollowUpDelivery::NewTask)
}

// Only a lost target can give the original input back for a new task. Never
// retarget a replacement turn or retry a denial, limit or future refusal.
fn fallback_input(
    child: &ChildId,
    rejection: ChildSteerRejection,
) -> Result<UserInput, RuntimeError> {
    let error = match rejection.reason {
        Refusal::Turn(SteerRejectionReason::NoActiveTurn) | Refusal::TurnChanged => {
            return Ok(rejection.into_input());
        }
        Refusal::Denied(error) => *error,
        Refusal::UnknownChild => {
            RuntimeError::new(ErrorKind::NotFound, format!("unknown child `{child}`"))
        }
        Refusal::ExternalAgent => RuntimeError::conflict(format!(
            "child `{child}` runs on an installed coding agent and cannot take messages while it runs; wait for its outcome or stop it"
        )),
        Refusal::Interrupted => RuntimeError::conflict(format!(
            "child `{child}` is interrupted; use explicit resume if its checkpoint is resumable"
        )),
        Refusal::Turn(reason) => {
            let refusal = SteerRejection::new(reason, rejection.input);
            RuntimeError::conflict(format!("child `{child}` refused the message: {refusal}"))
        }
        reason => RuntimeError::conflict(format!("follow_up for `{child}` refused: {reason}")),
    };
    Err(error)
}
