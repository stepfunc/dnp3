// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::ffi::CString;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::time::Duration;

use dnp3::app::Period;
use dnp3::ffi::MasterHandle;
use dnp3::master::MasterChannel;
use dnp3::tcp::{AcceptAction, AcceptConfig, AcceptedSession, LinkIdConfig, Reject, ServerHandle};

use crate::ffi;
use crate::ffi::ParamError;
use crate::handler::Application;
use crate::slot::Config;

/// A running server, which stops when this is dropped
pub type MasterServer = ServerHandle;

pub struct AcceptHandler {
    action: Option<AcceptAction>,
}

pub struct IdentifiedLinkHandler {
    action: Option<AcceptConfig>,
}

pub(crate) unsafe fn master_server_destroy(instance: *mut MasterServer) {
    if !instance.is_null() {
        drop(unsafe { Box::from_raw(instance) });
    }
}

pub(crate) unsafe fn master_server_get_local_port(instance: *mut MasterServer) -> u16 {
    unsafe { instance.as_ref() }.map_or(0, |server| server.local_addr().port())
}

pub(crate) unsafe fn master_server_shutdown(instance: *mut MasterServer) {
    if let Some(server) = unsafe { instance.as_ref() } {
        server.shutdown();
    }
}

pub(crate) unsafe fn master_server_start_tcp(
    runtime: *mut crate::Runtime,
    tcp: *mut crate::TcpServerConfig,
    link_id_config: *mut crate::LinkIdConfig,
    connection_handler: ffi::ConnectionHandler,
) -> Result<*mut MasterServer, ParamError> {
    let runtime = unsafe { crate::runtime_handle(runtime) }?;
    let tcp = unsafe { Config::copy(tcp) }?.server();
    let server = dnp3::tcp::MasterServer::new(tcp, unsafe { Config::copy(link_id_config) }?);
    let (handle, task) = runtime.block_on(server.bind())??;
    runtime.spawn(task.run(connection_handler))?;
    Ok(Box::into_raw(Box::new(handle)))
}

pub(crate) fn link_id_config_create() -> *mut crate::LinkIdConfig {
    Config::create(LinkIdConfig::new())
}

pub(crate) unsafe fn link_id_config_destroy(instance: *mut crate::LinkIdConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn link_id_config_set_max_tasks(instance: *mut crate::LinkIdConfig, value: u16) {
    let value = NonZeroUsize::new(value.into()).unwrap_or(NonZeroUsize::MIN);
    unsafe { Config::set(instance, |x| x.max_tasks(value)) };
}

pub(crate) unsafe fn link_id_config_set_timeout(
    instance: *mut crate::LinkIdConfig,
    value: Duration,
) {
    let value = Period::saturating(value);
    unsafe { Config::set(instance, |x| x.timeout(value)) };
}

pub(crate) unsafe fn link_id_config_set_decode_level(
    instance: *mut crate::LinkIdConfig,
    value: ffi::PhysDecodeLevel,
) {
    unsafe { Config::set(instance, |x| x.decode_level(value.into())) };
}

pub(crate) unsafe fn accept_handler_accept(
    instance: *mut AcceptHandler,
    error_mode: ffi::LinkErrorMode,
    config: *mut crate::MasterChannelConfig,
) -> Result<(), ParamError> {
    let handler = unsafe { instance.as_mut() }.ok_or(ParamError::NullParameter)?;
    handler.action = Some(AcceptAction::Accept(
        AcceptConfig::new(unsafe { Config::copy(config) }?).link_error_mode(error_mode.into()),
    ));
    Ok(())
}

pub(crate) unsafe fn identified_link_handler_accept(
    instance: *mut IdentifiedLinkHandler,
    error_mode: ffi::LinkErrorMode,
    config: *mut crate::MasterChannelConfig,
) -> Result<(), ParamError> {
    let handler = unsafe { instance.as_mut() }.ok_or(ParamError::NullParameter)?;
    handler.action = Some(
        AcceptConfig::new(unsafe { Config::copy(config) }?).link_error_mode(error_mode.into()),
    );
    Ok(())
}

pub(crate) unsafe fn accept_handler_get_link_identity(
    instance: *mut AcceptHandler,
) -> Result<(), ParamError> {
    let handler = unsafe { instance.as_mut() }.ok_or(ParamError::NullParameter)?;
    handler.action = Some(AcceptAction::GetLinkIdentity);
    Ok(())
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
        // without a callback to take the channel, the session is dropped unrun, which closes
        // the connection
        if self.start.is_none() {
            return;
        }
        let Some((addr, channel)) = binding_channel(channel, addr) else {
            return;
        };
        // the session runs before the binding gets its channel, so the binding can set it up
        tokio::spawn(session.run());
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
        // as in `start`
        if self.start_with_link_id.is_none() {
            return;
        }
        let Some((addr, channel)) = binding_channel(channel, addr) else {
            return;
        };
        tokio::spawn(session.run());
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
    Some((
        addr,
        crate::MasterChannel::create(runtime, MasterHandle::Stream(channel)),
    ))
}
