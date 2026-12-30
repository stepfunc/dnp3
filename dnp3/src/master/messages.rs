// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::app::{FunctionCode, Period};
use crate::link::EndpointAddress;
use crate::master::promise::{Promise, PromiseFamily};
use crate::master::{
    AssociationConfig, AssociationError, MasterApplication, PollError, ReadRequest, Request,
    TaskError,
};
use dnp3_core::driver::PhysAddr;
use dnp3_core::master::{EmptyResponseFunction, PollId, UserRequest};

/// Messages sent from the handles to the master task via an mpsc.
pub(crate) enum Message<A: MasterApplication> {
    /// Add an association with the outstation's address and where it's reached
    AddAssociation(
        EndpointAddress,
        PhysAddr,
        AssociationConfig,
        Box<A>,
        Promise<Result<(), AssociationError>>,
    ),
    /// Remove the association with this address
    RemoveAssociation(EndpointAddress),
    /// Add a poll to the association with this address, replying with its id
    AddPoll(
        EndpointAddress,
        ReadRequest,
        Period,
        Promise<Result<PollId, PollError>>,
    ),
    /// Make a poll due now
    DemandPoll(PollId),
    /// Remove a poll
    RemovePoll(PollId),
    /// A request to the association with this address
    Request(EndpointAddress, MasterRequest<A>),
    /// A request that can't be made, to fail with this error once it's taken, as the master fails
    /// one it can't encode
    InvalidRequest(TaskError, Promise<Result<(), TaskError>>),
}

/// The request to an outstation of a master whose requesters wait on promises
pub(crate) type MasterRequest<A> = UserRequest<A, PromiseFamily>;

impl<A: MasterApplication> Message<A> {
    /// `request` with the function code `function` to the association with `address`, expecting an
    /// empty response. One whose response isn't empty can't be made
    pub(crate) fn empty_response_request(
        address: EndpointAddress,
        function: FunctionCode,
        request: Request,
        done: Promise<Result<(), TaskError>>,
    ) -> Self {
        match EmptyResponseFunction::try_from(function) {
            Ok(function) => {
                let request = UserRequest::expect_empty_response(function, request, done);
                Self::Request(address, request)
            }
            Err(err) => Self::InvalidRequest(err, done),
        }
    }
}
