// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Example of running a master as a TCP server
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio_stream::StreamExt;
use tokio_util::codec::{FramedRead, LinesCodec};

use dnp3::decode::*;
use dnp3::link::*;
use dnp3::master::*;
use dnp3::tcp::*;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_target(false)
        .init();

    // ANCHOR: create_master_tcp_server
    let server = MasterServer::new(
        TcpServer::new("127.0.0.1:20000".parse()?),
        LinkIdConfig::default().decode_level(PhysDecodeLevel::Data),
    );
    let (_server, task) = server.bind().await?;
    tokio::spawn(task.run(ConnectionHandler {
        sessions: Default::default(),
        starts: 0,
    }));
    // ANCHOR_END: create_master_tcp_server

    let mut reader = FramedRead::new(tokio::io::stdin(), LinesCodec::new());

    // exit on "x" or at the end of input
    while let Some(line) = reader.next().await {
        if line? == "x" {
            return Ok(());
        }
    }
    Ok(())
}

/// The latest session of each outstation, by its link address
struct Session {
    /// which start it was, to tell it from a session it replaced
    start: u64,
    /// set once the session's channel is set up
    association: Option<AssociationHandle<NullApplication>>,
}

/// A session that replaces another from the same address drops the old one's handle, which ends it
type Sessions = Arc<Mutex<HashMap<u16, Session>>>;

struct ConnectionHandler {
    sessions: Sessions,
    /// how many sessions have started
    starts: u64,
}

// ANCHOR: start_channel
async fn setup_channel(
    channel: MasterChannel<NullApplication>,
    source: u16,
) -> Result<AssociationHandle<NullApplication>, Box<dyn std::error::Error>> {
    let association = channel
        .add_association(
            EndpointAddress::try_new(source)?,
            AssociationConfig::default(),
            NullApplication,
        )
        .await?;
    channel.enable();
    Ok(association)
}
// ANCHOR_END: start_channel

// ANCHOR: connection_handler
impl dnp3::tcp::ConnectionHandler for ConnectionHandler {
    type Application = NullApplication;

    async fn accept(&mut self, _: SocketAddr) -> Result<AcceptAction, Reject> {
        Ok(AcceptAction::GetLinkIdentity)
    }

    fn start(
        &mut self,
        _: MasterChannel<NullApplication>,
        _: AcceptedSession<NullApplication>,
        _: SocketAddr,
    ) {
        // only sessions with a link identity are accepted
    }

    async fn accept_link_id(
        &mut self,
        addr: SocketAddr,
        source: u16,
        destination: u16,
    ) -> Result<AcceptConfig, Reject> {
        tracing::info!("accepted from {addr:?}:{source}");
        // the master answers with the address the outstation sent to
        let address = EndpointAddress::try_new(destination).map_err(|_| Reject)?;
        let config = MasterChannelConfig::new(MasterConfig::new(address))
            .decode_level(AppDecodeLevel::ObjectValues.into());
        Ok(AcceptConfig::new(config))
    }

    fn start_with_link_id(
        &mut self,
        channel: MasterChannel<NullApplication>,
        session: AcceptedSession<NullApplication>,
        _addr: SocketAddr,
        source: u16,
        destination: u16,
    ) {
        tracing::info!("start with source = {source} dest = {destination}");

        // recorded here, in the order sessions start, since their setups can finish in any order
        self.starts += 1;
        let start = self.starts;
        self.sessions.lock().unwrap().insert(
            source,
            Session {
                start,
                association: None,
            },
        );

        // the session runs first: setting up its channel waits for it
        tokio::spawn(session.run());
        let sessions = self.sessions.clone();
        tokio::spawn(async move {
            match setup_channel(channel, source).await {
                Ok(association) => {
                    // a session that a newer one replaced while it was set up is dropped
                    if let Some(latest) = sessions.lock().unwrap().get_mut(&source) {
                        if latest.start == start {
                            latest.association = Some(association);
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!("channel setup failed: {err}");
                }
            }
        });
    }
}
// ANCHOR_END: connection_handler

/// An application that ignores every callback
struct NullApplication;

impl ReadHandler for NullApplication {}

impl MasterApplication for NullApplication {
    type RequestReader = NoReader;
    type FileReader = NoReader;
}
