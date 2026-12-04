// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::Shutdown;
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::error::{AssociationError, PollErrorKind, TaskErrorKind};
use crate::master::poll::PollMsg;
use crate::master::promise::{Promise, PromiseFamily};
use crate::master::tasks::QueuedTask;
use crate::master::{AssociationConfig, MasterApplication};
use crate::transport::FragmentAddr;
use crate::util::lifecycle::Enabled;

/// Messages sent from the handles to the master task via an mpsc.
pub(crate) enum Message<A: MasterApplication> {
    /// Message to send to the master
    Master(MasterMsg<A>),
    /// Message to send to an association
    Association(AssociationMsg<A>),
}

pub(crate) enum MasterMsg<A: MasterApplication> {
    /// enable or disable communication
    EnableCommunication(Enabled),
    /// Add an association to the master
    AddAssociation(
        FragmentAddr,
        AssociationConfig,
        Box<A>,
        Promise<Result<(), AssociationError>>,
    ),
    /// Remove an association from the master
    RemoveAssociation(EndpointAddress),
    /// Set the decoding level
    SetDecodeLevel(DecodeLevel),
    /// Get the decoding level
    GetDecodeLevel(Promise<Result<DecodeLevel, Shutdown>>),
}

pub(crate) struct AssociationMsg<A: MasterApplication> {
    pub(crate) address: EndpointAddress,
    pub(crate) details: AssociationMsgType<A>,
}

pub(crate) enum AssociationMsgType<A: MasterApplication> {
    /// Queue an I/O task for execution later
    QueueTask(QueuedTask<A, PromiseFamily>),
    /// Modify polls
    Poll(PollMsg),
}

impl<A: MasterApplication> AssociationMsg<A> {
    pub(crate) fn on_association_failure(self) {
        self.details.on_association_failure(self.address);
    }
}

impl<A: MasterApplication> AssociationMsgType<A> {
    pub(crate) fn on_association_failure(self, address: EndpointAddress) {
        match self {
            AssociationMsgType::QueueTask(task) => {
                task.on_task_error(TaskErrorKind::NoSuchAssociation(address));
            }
            AssociationMsgType::Poll(msg) => {
                msg.on_error(PollErrorKind::NoSuchAssociation(address));
            }
        }
    }
}
