// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::ffi::CString;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::time::Duration;

use dnp3::app::Timeout;
use dnp3::master::MasterChannel;
use dnp3::tcp::{AcceptAction, AcceptConfig, AcceptedSession, LinkIdConfig, Reject, ServerHandle};

use crate::ffi;
use crate::ffi::ParamError;
use crate::handler::Application;
use crate::slot::{Config, Slot};

pub struct MasterServer {
    handle: ServerHandle,
}

pub struct AcceptHandler {
    action: Option<AcceptAction>,
}

pub struct IdentifiedLinkHandler {
    action: Option<AcceptConfig>,
}

pub(crate) unsafe fn master_server_destroy(instance: *mut MasterServer) {
    if !instance.is_null() {
        drop(Box::from_raw(instance));
    }
}

pub(crate) unsafe fn master_server_shutdown(instance: *mut MasterServer) {
    if let Some(server) = instance.as_ref() {
        server.handle.shutdown();
    }
}

pub(crate) unsafe fn master_server_start(
    runtime: *mut crate::Runtime,
    server: *mut crate::TcpServer,
    link_id_config: *mut crate::LinkIdConfig,
    connection_handler: ffi::ConnectionHandler,
) -> Result<*mut MasterServer, ParamError> {
    let runtime = crate::runtime_handle(runtime)?;
    let link_id_config = Config::copy(link_id_config)?;
    let server_slot = Slot::get(server)?;
    // taken inside the future the runtime runs, so a refused call leaves the server unconsumed
    let (handle, task) = runtime.block_on(async {
        let server = server_slot.take()?;
        dnp3::tcp::MasterServer::new(server, link_id_config)
            .bind()
            .await
            .map_err(ParamError::from)
    })??;
    runtime.spawn(task.run(connection_handler))?;
    Ok(Box::into_raw(Box::new(MasterServer { handle })))
}

pub(crate) fn link_id_config_create() -> *mut crate::LinkIdConfig {
    Config::create(LinkIdConfig::new())
}

pub(crate) unsafe fn link_id_config_destroy(instance: *mut crate::LinkIdConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn link_id_config_set_max_tasks(
    instance: *mut crate::LinkIdConfig,
    value: u16,
) -> Result<(), ParamError> {
    let value = NonZeroUsize::new(value.into()).unwrap_or(NonZeroUsize::MIN);
    Config::update(instance, |x| x.max_tasks(value))
}

pub(crate) unsafe fn link_id_config_set_timeout(
    instance: *mut crate::LinkIdConfig,
    value: Duration,
) -> Result<(), ParamError> {
    let value = Timeout::saturating(value);
    Config::update(instance, |x| x.timeout(value))
}

pub(crate) unsafe fn link_id_config_set_decode_level(
    instance: *mut crate::LinkIdConfig,
    value: ffi::PhysDecodeLevel,
) -> Result<(), ParamError> {
    Config::update(instance, |x| x.decode_level(value.into()))
}

pub unsafe fn accept_handler_accept(
    instance: *mut AcceptHandler,
    error_mode: ffi::LinkErrorMode,
    config: *mut crate::MasterChannelConfig,
) -> ParamError {
    unsafe fn inner(
        instance: *mut AcceptHandler,
        error_mode: ffi::LinkErrorMode,
        config: *mut crate::MasterChannelConfig,
    ) -> Result<(), ParamError> {
        let handler = instance.as_mut().ok_or(ParamError::NullParameter)?;

        handler.action = Some(AcceptAction::Accept(
            AcceptConfig::new(Config::copy(config)?.to_config()).link_error_mode(error_mode.into()),
        ));

        Ok(())
    }

    match inner(instance, error_mode, config) {
        Ok(()) => ParamError::Ok,
        Err(err) => err,
    }
}

pub unsafe fn identified_link_handler_accept(
    instance: *mut IdentifiedLinkHandler,
    error_mode: ffi::LinkErrorMode,
    config: *mut crate::MasterChannelConfig,
) -> ParamError {
    unsafe fn inner(
        instance: *mut IdentifiedLinkHandler,
        error_mode: ffi::LinkErrorMode,
        config: *mut crate::MasterChannelConfig,
    ) -> Result<(), ParamError> {
        let handler = instance.as_mut().ok_or(ParamError::NullParameter)?;

        handler.action = Some(
            AcceptConfig::new(Config::copy(config)?.to_config()).link_error_mode(error_mode.into()),
        );

        Ok(())
    }

    match inner(instance, error_mode, config) {
        Ok(()) => ParamError::Ok,
        Err(err) => err,
    }
}

pub unsafe fn accept_handler_get_link_identity(instance: *mut AcceptHandler) -> ParamError {
    let handler = match instance.as_mut() {
        None => return ParamError::NullParameter,
        Some(x) => x,
    };

    handler.action = Some(AcceptAction::GetLinkIdentity);

    ParamError::Ok
}

impl dnp3::tcp::ConnectionHandler for ffi::ConnectionHandler {
    type Application = Application;

    async fn accept(&mut self, addr: SocketAddr) -> Result<AcceptAction, Reject> {
        let mut handler = AcceptHandler { action: None };
        let addr = CString::new(addr.to_string()).map_err(|_| Reject)?;
        Self::accept(self, &addr, &mut handler);
        match handler.action {
            None => Err(Reject),
            Some(x) => Ok(x),
        }
    }

    fn start(
        &mut self,
        channel: MasterChannel<Application>,
        session: AcceptedSession<Application>,
        addr: SocketAddr,
    ) {
        // the session runs before the binding gets its channel, so the binding can set it up
        // from the callback
        tokio::spawn(session.run());
        // without a callback to take ownership, dropping the channel here releases it
        if self.start.is_none() {
            return;
        }
        let Some((addr, channel)) = binding_channel(channel, addr) else {
            return;
        };
        Self::start(self, &addr, channel);
    }

    async fn accept_link_id(
        &mut self,
        addr: SocketAddr,
        source: u16,
        destination: u16,
    ) -> Result<AcceptConfig, Reject> {
        let mut handler = IdentifiedLinkHandler { action: None };
        let addr = CString::new(addr.to_string()).map_err(|_| Reject)?;
        Self::accept_with_link_id(self, &addr, source, destination, &mut handler);
        match handler.action {
            None => Err(Reject),
            Some(x) => Ok(x),
        }
    }

    fn start_with_link_id(
        &mut self,
        channel: MasterChannel<Application>,
        session: AcceptedSession<Application>,
        addr: SocketAddr,
        source: u16,
        destination: u16,
    ) {
        tokio::spawn(session.run());
        // without a callback to take ownership, dropping the channel here releases it
        if self.start_with_link_id.is_none() {
            return;
        }
        let Some((addr, channel)) = binding_channel(channel, addr) else {
            return;
        };
        Self::start_with_link_id(self, &addr, source, destination, channel);
    }
}

/// The address and channel of an accepted session to give the callback. Returns nothing,
/// releasing the channel, if the address can't be a C string.
fn binding_channel(
    channel: MasterChannel<Application>,
    addr: SocketAddr,
) -> Option<(CString, *mut crate::MasterChannel)> {
    let addr = CString::new(addr.to_string()).ok()?;
    let runtime = crate::RuntimeHandle::new(tokio::runtime::Handle::current());
    Some((addr, crate::MasterChannel::accepted(runtime, channel)))
}
