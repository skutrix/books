//! Who may do what. The server and database both rely on these rules.

use crate::{Actor, CoreError, CoreResult, ProposalStatus, Role};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Read,
    /// Propose, revise, withdraw, and import raw data.
    Propose,
    /// Approve, reject, or escalate a proposal awaiting review.
    Review,
    /// Post an entry that should have a document behind it and has none: whoever does answers for it.
    PostWithoutDocument,
    /// Decide an escalated proposal.
    DecideEscalation,
    /// Start agent jobs and read their runs. Makers and reviewers may not:
    /// a run's transcript would show one side the other's reasoning.
    RunJobs,
    /// See what the owner has open, show them a page, and ask them something in the app. A maker may only in a
    /// job the owner started and is there for.
    Guide,
    /// Choose which mail no documents are taken from. Not for a scheduled agent: a document's own words could talk it
    /// into hiding a vendor's bills.
    IgnoreMail,
    /// Set up companies, accounts, tokens, job settings, and period locks.
    Administer,
}

pub fn allowed(role: Role, action: Action) -> bool {
    use Action::*;
    use Role::*;
    match action {
        Read => true,
        Propose => matches!(role, Human | Maker | Interactive | System),
        Review => matches!(role, Human | Reviewer | System),
        PostWithoutDocument | DecideEscalation => matches!(role, Human),
        RunJobs | IgnoreMail => matches!(role, Human | Interactive),
        Guide => matches!(role, Maker | Interactive),
        Administer => matches!(role, Human),
    }
}

pub fn ensure(actor: &Actor, action: Action) -> CoreResult<()> {
    if allowed(actor.role, action) {
        Ok(())
    } else {
        Err(CoreError::Forbidden(format!(
            "role '{}' may not {}",
            actor.role,
            match action {
                Action::Read => "read",
                Action::Propose => "propose changes",
                Action::Review => "review proposals",
                Action::PostWithoutDocument => "post an expense that has no invoice or receipt",
                Action::DecideEscalation => "decide escalated proposals",
                Action::RunJobs => "start or inspect agent jobs",
                Action::Guide => "show or ask the owner something in the app",
                Action::IgnoreMail => "choose which mail is ignored",
                Action::Administer => "change setup",
            }
        )))
    }
}

/// The proposer of a change, as recorded on the proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposer {
    pub token_id: i64,
    pub job_id: Option<String>,
}

/// Checks that `reviewer` may act on a proposal in `status` made by `proposer`.
/// Agents can never review their own work, nor work from their own job run.
pub fn ensure_can_review(reviewer: &Actor, proposer: &Proposer, status: ProposalStatus) -> CoreResult<()> {
    match status {
        ProposalStatus::Proposed => ensure(reviewer, Action::Review)?,
        ProposalStatus::Escalated => ensure(reviewer, Action::DecideEscalation)?,
        other => {
            return Err(CoreError::Invalid(format!("proposal is '{other}', so it cannot be reviewed")));
        }
    }
    if matches!(reviewer.role, Role::Human | Role::System) {
        return Ok(());
    }
    if reviewer.token_id == proposer.token_id {
        return Err(CoreError::Forbidden("a proposal cannot be reviewed by the session that made it".into()));
    }
    if reviewer.job_id.is_some() && reviewer.job_id == proposer.job_id {
        return Err(CoreError::Forbidden("a proposal cannot be reviewed by the job run that made it".into()));
    }
    Ok(())
}

/// A reviewer's rejection becomes an escalation once the maker has already revised once.
pub fn rejection_outcome(revision: i64) -> ProposalStatus {
    if revision >= 1 {
        ProposalStatus::Escalated
    } else {
        ProposalStatus::Rejected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(id: i64, role: Role, job: Option<&str>) -> Actor {
        Actor { token_id: id, role, label: "t".into(), job_id: job.map(String::from) }
    }
    fn proposer(id: i64, job: Option<&str>) -> Proposer {
        Proposer { token_id: id, job_id: job.map(String::from) }
    }

    #[test]
    fn role_matrix() {
        assert!(allowed(Role::Maker, Action::Propose));
        assert!(!allowed(Role::Maker, Action::Review));
        assert!(allowed(Role::Reviewer, Action::Review));
        assert!(!allowed(Role::Reviewer, Action::Propose));
        assert!(allowed(Role::Interactive, Action::Propose));
        assert!(!allowed(Role::Interactive, Action::Review));
        assert!(!allowed(Role::Reviewer, Action::DecideEscalation));
        assert!(allowed(Role::Interactive, Action::RunJobs) && allowed(Role::Human, Action::RunJobs));
        assert!(!allowed(Role::Maker, Action::IgnoreMail) && !allowed(Role::Reviewer, Action::IgnoreMail));
        assert!(!allowed(Role::Maker, Action::RunJobs) && !allowed(Role::Reviewer, Action::RunJobs));
        for role in Role::ALL {
            assert!(allowed(*role, Action::Read));
            assert_eq!(allowed(*role, Action::Administer), *role == Role::Human);
            assert_eq!(allowed(*role, Action::PostWithoutDocument), *role == Role::Human);
        }
    }

    #[test]
    fn separation_of_duties() {
        let p = ProposalStatus::Proposed;
        assert!(ensure_can_review(&actor(2, Role::Reviewer, None), &proposer(1, None), p).is_ok());
        assert!(ensure_can_review(&actor(1, Role::Reviewer, None), &proposer(1, None), p).is_err());
        assert!(ensure_can_review(&actor(2, Role::Reviewer, Some("j1")), &proposer(1, Some("j1")), p).is_err());
        assert!(ensure_can_review(&actor(2, Role::Reviewer, Some("j2")), &proposer(1, Some("j1")), p).is_ok());
        assert!(ensure_can_review(&actor(2, Role::Maker, None), &proposer(1, None), p).is_err());
        // Humans may approve their own manual changes.
        assert!(ensure_can_review(&actor(1, Role::Human, None), &proposer(1, None), p).is_ok());
    }

    #[test]
    fn only_humans_decide_escalations() {
        let e = ProposalStatus::Escalated;
        assert!(ensure_can_review(&actor(2, Role::Reviewer, None), &proposer(1, None), e).is_err());
        assert!(ensure_can_review(&actor(3, Role::Human, None), &proposer(1, None), e).is_ok());
        assert!(ensure_can_review(&actor(3, Role::Human, None), &proposer(1, None), ProposalStatus::Posted).is_err());
    }

    #[test]
    fn second_rejection_escalates() {
        assert_eq!(rejection_outcome(0), ProposalStatus::Rejected);
        assert_eq!(rejection_outcome(1), ProposalStatus::Escalated);
    }
}
