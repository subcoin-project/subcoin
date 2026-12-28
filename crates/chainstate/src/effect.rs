use crate::{
    Block, Fault, Tip,
    branch::Route,
    recover::{Outcome, Request},
    validation::{ActiveRead, Completion, ReadPlan, ValidationJob},
};
use alloc::{boxed::Box, vec::Vec};
use subcoin_consensus::{Change, Hash};

#[derive(Debug)]
pub enum Event {
    Submit { bytes: Vec<u8>, now: u64 },
    Done(Box<Completion>),
    Read(ActiveRead),
    CancelJob(u64),
    Durable(Receipt),
    Uncertain(Ticket),
}

#[derive(Debug)]
pub enum Effect {
    Validate(Box<ValidationJob>),
    Read(Box<ReadPlan>),
    Persist(Box<Write>),
    Reply(Reply),
    Reconcile(Request),
    Idle,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    Reject(&'static str),
    Defer(&'static str),
    Unsupported(&'static str),
    Failed(Fault),
    Committed(Outcome),
    CommittedBatch(Vec<Outcome>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    pub boot: u64,
    pub dispatch: u64,
    pub request: Request,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultKind {
    Reserved,
    Terminal(Box<Outcome>),
    TerminalBatch(Vec<Outcome>),
    RolledBack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub ticket: Ticket,
    pub result: ResultKind,
}

/// One complete block in the ordered active-to-candidate transition.
/// Disconnect changes already run in reverse with before and after exchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub hash: Hash,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activation {
    pub rebuild: bool,
    pub block: Block,
    pub route: Route,
    pub steps: Vec<Step>,
    pub staged: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub rebuild: bool,
    pub namespace: u64,
    pub cursor: u32,
    pub target: Hash,
    pub step: Step,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancellation {
    pub generation: u64,
    pub tip: Tip,
}

/// Only chainstate issues this authority. Storage must compare its ticket under the writer lock.
///
/// ```compile_fail,E0451
/// use subcoin_chainstate::{Permit,Ticket};
/// fn fake(t:Ticket)->Permit<()> { Permit{ticket:t,payload:()} }
/// ```
/// ```compile_fail,E0451
/// use subcoin_chainstate::{CancelPermit,Cancellation,Ticket};
/// fn fake(t:Ticket,p:Cancellation)->CancelPermit { CancelPermit{ticket:t,payload:p} }
/// ```
#[derive(Debug)]
pub struct Permit<T> {
    pub(crate) ticket: Ticket,
    pub(crate) payload: T,
}

impl<T> Permit<T> {
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }
    pub fn payload(&self) -> &T {
        &self.payload
    }
}

pub type ReservePermit = Permit<()>;
pub type CommitPermit = Permit<Activation>;
pub type CatalogPermit = Permit<Block>;
pub type StagePermit = Permit<Stage>;
pub type CancelPermit = Permit<Cancellation>;

#[derive(Debug)]
pub enum Write {
    Reserve(ReservePermit),
    ReserveExtension(Permit<subcoin_consensus::flags::Network>),
    Extend(Permit<crate::append::Append>),
    ExtendBatch(Permit<crate::append::AppendBatch>),
    AdvanceBranch(Permit<crate::staging::Batch>),
    Prune(Permit<crate::prune::Window>),
    Apply(CommitPermit),
    Catalog(CatalogPermit),
    Stage(StagePermit),
    Cancel(CancelPermit),
}
impl Write {
    pub fn ticket(&self) -> Ticket {
        match self {
            Self::Reserve(p) => p.ticket,
            Self::ReserveExtension(p) => p.ticket,
            Self::Extend(p) => p.ticket,
            Self::ExtendBatch(p) => p.ticket,
            Self::AdvanceBranch(p) => p.ticket,
            Self::Prune(p) => p.ticket,
            Self::Apply(p) => p.ticket,
            Self::Catalog(p) => p.ticket,
            Self::Stage(p) => p.ticket,
            Self::Cancel(p) => p.ticket,
        }
    }
}
