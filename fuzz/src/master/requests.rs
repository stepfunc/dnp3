// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's configuration and user requests, built from the case through the public API

use std::cell::RefCell;
use std::num::NonZeroU16;
use std::rc::Rc;

use dnp3_core::app::attr::{AttrSet, FloatType, OwnedAttrValue, OwnedAttribute};
use dnp3_core::app::control::{
    ControlCode, Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4, OpType,
    TripCloseCode,
};
use dnp3_core::app::{
    EventClasses, FreezeInterval, Period, PermissionSet, Permissions, RetryStrategy, Timestamp,
    Variation,
};
use dnp3_core::link::EndpointAddress;
use dnp3_core::master::{
    AssociationConfig, AuthKey, BlockNumber, Classes, CommandBuilder, CommandHeaders, CommandMode,
    CommandSupport, DeadBandHeader, EmptyResponseFunction, FileCredentials, FileHandle,
    FileReadConfig, OpenFileRequest, OpenMode, ReadRequest, Request, Session, TaskError,
    TimeSyncProcedure,
};

use super::app::{FuzzApp, FuzzFileReader, ReaderPlan, Sink, Sinks};
use super::case::{
    AssociationCase, AttrValueCase, ClassesCase, Command, CommandCase, DeadBandCase, EmptyFunction,
    FileReadCase, OpenModeCase, PollCase, ReadHeader, RequestHeader, SyncProcedure, UserRequest,
};
use super::record::Record;

/// The variations a READ asks for
const READ_VARIATIONS: &[Variation] = &[
    Variation::Group1Var0,
    Variation::Group1Var1,
    Variation::Group1Var2,
    Variation::Group2Var0,
    Variation::Group2Var1,
    Variation::Group2Var2,
    Variation::Group2Var3,
    Variation::Group3Var0,
    Variation::Group3Var2,
    Variation::Group4Var0,
    Variation::Group10Var0,
    Variation::Group10Var2,
    Variation::Group11Var0,
    Variation::Group13Var0,
    Variation::Group20Var0,
    Variation::Group20Var1,
    Variation::Group21Var0,
    Variation::Group22Var0,
    Variation::Group23Var0,
    Variation::Group30Var0,
    Variation::Group30Var1,
    Variation::Group30Var5,
    Variation::Group31Var0,
    Variation::Group32Var0,
    Variation::Group33Var0,
    Variation::Group34Var0,
    Variation::Group40Var0,
    Variation::Group42Var0,
    Variation::Group43Var0,
    Variation::Group50Var1,
    Variation::Group60Var1,
    Variation::Group60Var2,
    Variation::Group60Var3,
    Variation::Group60Var4,
    Variation::Group80Var1,
    Variation::Group102Var0,
    Variation::Group110(0),
    Variation::Group111(0),
];

pub(crate) fn endpoint(address: u16) -> EndpointAddress {
    EndpointAddress::try_new(address).expect("an endpoint address")
}

fn event_classes(bits: u8) -> EventClasses {
    EventClasses::new(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0)
}

fn classes(case: ClassesCase) -> Classes {
    Classes::new(case.class0, event_classes(case.events))
}

fn period(units: u8) -> Period {
    Period::from_millis(100 * (u64::from(units) + 1))
}

fn procedure(procedure: SyncProcedure) -> TimeSyncProcedure {
    match procedure {
        SyncProcedure::Lan => TimeSyncProcedure::Lan,
        SyncProcedure::NonLan => TimeSyncProcedure::NonLan,
        SyncProcedure::DirectWriteAbsTime => TimeSyncProcedure::DirectWriteAbsTime,
    }
}

pub(crate) fn association(case: &AssociationCase) -> AssociationConfig {
    let max_queued = NonZeroU16::new(u16::from(case.max_queued % 16) + 1).expect("not zero");
    AssociationConfig::default()
        .response_timeout(period(case.response_timeout))
        .disable_unsol_classes(event_classes(case.disable_unsolicited))
        .enable_unsol_classes(event_classes(case.enable_unsolicited))
        .startup_integrity_classes(classes(case.integrity))
        .auto_time_sync(case.auto_time_sync.map(procedure))
        .auto_tasks_retry_strategy(RetryStrategy::new(
            period(case.retry.0),
            period(case.retry.1),
        ))
        .keep_alive(case.keep_alive.map(|x| Period::from_secs(u64::from(x) + 1)))
        .auto_integrity_scan_on_buffer_overflow(case.overflow_scan)
        .event_scan_on_events_available(event_classes(case.event_scan))
        .max_queued_user_requests(max_queued)
}

/// The READ and period of a poll
pub(crate) fn poll(case: &PollCase) -> (ReadRequest, Period) {
    (read_request(&case.read), period(case.period))
}

fn variation(index: u8) -> Variation {
    READ_VARIATIONS[usize::from(index) % READ_VARIATIONS.len()]
}

fn read_request(headers: &[ReadHeader]) -> ReadRequest {
    headers
        .iter()
        .fold(ReadRequest::new(), |request, header| match *header {
            ReadHeader::Classes(x) => request.add_classes(classes(x)),
            ReadHeader::All(v) => request.add_all_objects(variation(v)),
            ReadHeader::Range8(v, start, stop) => {
                request.add_one_byte_range(variation(v), start, stop)
            }
            ReadHeader::Range16(v, start, stop) => {
                request.add_two_byte_range(variation(v), start, stop)
            }
            ReadHeader::Count8(v, count) => request.add_one_byte_limited_count(variation(v), count),
            ReadHeader::Count16(v, count) => {
                request.add_two_byte_limited_count(variation(v), count)
            }
            ReadHeader::Attribute(v, set) => request.add_device_attribute(v, AttrSet::new(set)),
        })
}

fn general_request(headers: &[RequestHeader]) -> Request {
    headers
        .iter()
        .fold(Request::new(), |request, header| match header {
            RequestHeader::Read(header) => match *header {
                ReadHeader::Classes(x) => request.add_classes(classes(x)),
                ReadHeader::All(v) => request.add_all_objects(variation(v)),
                ReadHeader::Range8(v, start, stop) => {
                    request.add_one_byte_range(variation(v), start, stop)
                }
                ReadHeader::Range16(v, start, stop) => {
                    request.add_two_byte_range(variation(v), start, stop)
                }
                ReadHeader::Count8(v, count) => {
                    request.add_one_byte_limited_count(variation(v), count)
                }
                ReadHeader::Count16(v, count) => {
                    request.add_two_byte_limited_count(variation(v), count)
                }
                ReadHeader::Attribute(v, _) => request.add_all_objects(Variation::Group0(v)),
            },
            RequestHeader::FreezeInterval { time, interval } => request.add_freeze_interval(
                FreezeInterval::new(Timestamp::new(time & 0xFFFF_FFFF_FFFF), *interval),
            ),
            RequestHeader::Attribute {
                set,
                variation,
                value,
            } => request.add_attribute(OwnedAttribute::new(
                AttrSet::new(*set),
                *variation,
                attr_value(value),
            )),
        })
}

fn attr_value(value: &AttrValueCase) -> OwnedAttrValue {
    match value {
        AttrValueCase::VisibleString(x) => OwnedAttrValue::VisibleString(x.clone()),
        AttrValueCase::UnsignedInt(x) => OwnedAttrValue::UnsignedInt(*x),
        AttrValueCase::SignedInt(x) => OwnedAttrValue::SignedInt(*x),
        AttrValueCase::F32(x) => OwnedAttrValue::FloatingPoint(FloatType::F32(*x)),
        AttrValueCase::F64(x) => OwnedAttrValue::FloatingPoint(FloatType::F64(*x)),
        AttrValueCase::OctetString(x) => OwnedAttrValue::OctetString(x.clone()),
        AttrValueCase::Dnp3Time(x) => {
            OwnedAttrValue::Dnp3Time(Timestamp::new(x & 0xFFFF_FFFF_FFFF))
        }
        AttrValueCase::BitString(x) => OwnedAttrValue::BitString(x.clone()),
    }
}

fn empty_function(function: EmptyFunction) -> EmptyResponseFunction {
    match function {
        EmptyFunction::Write => EmptyResponseFunction::Write,
        EmptyFunction::ImmediateFreeze => EmptyResponseFunction::ImmediateFreeze,
        EmptyFunction::FreezeClear => EmptyResponseFunction::FreezeClear,
        EmptyFunction::FreezeAtTime => EmptyResponseFunction::FreezeAtTime,
        EmptyFunction::InitializeData => EmptyResponseFunction::InitializeData,
        EmptyFunction::InitializeApplication => EmptyResponseFunction::InitializeApplication,
        EmptyFunction::StartApplication => EmptyResponseFunction::StartApplication,
        EmptyFunction::StopApplication => EmptyResponseFunction::StopApplication,
        EmptyFunction::EnableUnsolicited => EmptyResponseFunction::EnableUnsolicited,
        EmptyFunction::DisableUnsolicited => EmptyResponseFunction::DisableUnsolicited,
        EmptyFunction::AssignClass => EmptyResponseFunction::AssignClass,
        EmptyFunction::RecordCurrentTime => EmptyResponseFunction::RecordCurrentTime,
    }
}

fn commands(cases: &[CommandCase]) -> CommandHeaders {
    let mut builder = CommandBuilder::new();
    for case in cases {
        if case.new_header {
            builder.finish_header();
        }
        match case.command {
            Command::Crob {
                control,
                count,
                on_time,
                off_time,
            } => {
                let code = ControlCode::new(
                    TripCloseCode::from(control >> 6),
                    OpType::from(control & 0x0F),
                    control & 0x20 != 0,
                );
                add(
                    &mut builder,
                    Group12Var1::new(code, count, on_time, off_time),
                    case,
                );
            }
            Command::I32(x) => add(&mut builder, Group41Var1::new(x), case),
            Command::I16(x) => add(&mut builder, Group41Var2::new(x), case),
            Command::F32(x) => add(&mut builder, Group41Var3::new(x), case),
            Command::F64(x) => add(&mut builder, Group41Var4::new(x), case),
        }
    }
    builder.build()
}

fn add<T>(builder: &mut CommandBuilder, command: T, case: &CommandCase)
where
    CommandBuilder: CommandSupport<T>,
{
    match u8::try_from(case.index) {
        Ok(index) if case.narrow => builder.add_u8(command, index),
        _ => builder.add_u16(command, case.index),
    }
}

fn dead_bands(cases: &[DeadBandCase]) -> Vec<DeadBandHeader> {
    cases
        .iter()
        .map(|case| match case {
            DeadBandCase::U16U8(x) => DeadBandHeader::group34_var1_u8(x.clone()),
            DeadBandCase::U16U16(x) => DeadBandHeader::group34_var1_u16(x.clone()),
            DeadBandCase::U32U8(x) => DeadBandHeader::group34_var2_u8(x.clone()),
            DeadBandCase::U32U16(x) => DeadBandHeader::group34_var2_u16(x.clone()),
            DeadBandCase::F32U8(x) => DeadBandHeader::group34_var3_u8(x.clone()),
            DeadBandCase::F32U16(x) => DeadBandHeader::group34_var3_u16(x.clone()),
        })
        .collect()
}

fn permissions(bits: u16) -> Permissions {
    let set = |bits: u16| PermissionSet {
        execute: bits & 1 != 0,
        write: bits & 2 != 0,
        read: bits & 4 != 0,
    };
    Permissions {
        world: set(bits),
        group: set(bits >> 3),
        owner: set(bits >> 6),
    }
}

fn file_read_config(case: &FileReadCase) -> (FileReadConfig, Option<FileCredentials>) {
    let config = FileReadConfig::new().max_block_size(case.max_block_size);
    let config = match case.max_file_size {
        Some(size) => config.max_file_size(usize::from(size)),
        None => config,
    };
    let credentials = case
        .credentials
        .as_ref()
        .map(|(user, password)| FileCredentials::new(user.as_str(), password.as_str()));
    (config, credentials)
}

/// The sink of a request whose result is a `Result`
fn sink<X, E>(station: usize, record: &Rc<RefCell<Record>>) -> Sink<Result<X, E>> {
    Sink::new(station, record, Result::is_ok)
}

/// Whether a read with a reader of its own succeeded. ORACLE: one that did told the reader it
/// returns of a fragment
fn read_with_succeeded(result: &Result<Box<FuzzApp>, TaskError>) -> bool {
    if let Ok(reader) = result {
        assert!(
            reader.fragments > 0,
            "a read with a reader of its own succeeded without telling it of a fragment"
        );
    }
    result.is_ok()
}

/// Make `request` of the outstation at `address`, whose record is `station`'s. ORACLE: a
/// request the API refuses failed when it's refused
pub(crate) fn submit(
    session: &mut Session<'_, FuzzApp, Sinks>,
    station: usize,
    address: EndpointAddress,
    request: &UserRequest,
    record: &Rc<RefCell<Record>>,
) {
    let result = make(session, station, address, request, record);
    if result.is_err() {
        let record = record.borrow();
        match request {
            UserRequest::ReadFile { .. } => record.readers.check_refused(),
            _ => record.requests.check_refused(),
        }
    }
}

fn make(
    session: &mut Session<'_, FuzzApp, Sinks>,
    station: usize,
    address: EndpointAddress,
    request: &UserRequest,
    record: &Rc<RefCell<Record>>,
) -> Result<(), TaskError> {
    match request {
        UserRequest::Read(headers) => {
            session.read(address, read_request(headers), sink(station, record))
        }
        UserRequest::ReadWith(headers) => {
            let reader = FuzzApp::new(station, record);
            let done = Sink::new(station, record, read_with_succeeded);
            session.read_with(address, read_request(headers), reader, done)
        }
        UserRequest::EmptyResponse { function, headers } => session.expect_empty_response(
            address,
            empty_function(*function),
            general_request(headers),
            sink(station, record),
        ),
        UserRequest::Operate {
            select_before_operate,
            commands: cases,
        } => {
            let mode = if *select_before_operate {
                CommandMode::SelectBeforeOperate
            } else {
                CommandMode::DirectOperate
            };
            session.operate(address, mode, commands(cases), sink(station, record))
        }
        UserRequest::OperateNoAck(cases) => {
            session.operate_no_ack(address, commands(cases), sink(station, record))
        }
        UserRequest::ColdRestart => session.cold_restart(address, sink(station, record)),
        UserRequest::WarmRestart => session.warm_restart(address, sink(station, record)),
        UserRequest::TimeSync(x) => {
            session.synchronize_time(address, procedure(*x), sink(station, record))
        }
        UserRequest::DeadBands(cases) => {
            session.write_dead_bands(address, dead_bands(cases), sink(station, record))
        }
        UserRequest::LinkStatus => session.check_link_status(address, sink(station, record)),
        UserRequest::FileAuth { user, password } => {
            let credentials = FileCredentials::new(user.as_str(), password.as_str());
            session.get_file_auth_key(address, credentials, sink(station, record))
        }
        UserRequest::OpenFile {
            name,
            mode,
            auth_key,
            size,
            permissions: bits,
            max_block_size,
        } => {
            let mode = match mode {
                OpenModeCase::Read => OpenMode::Read,
                OpenModeCase::Write => OpenMode::Write,
                OpenModeCase::Append => OpenMode::Append,
            };
            let request = OpenFileRequest::new(name.clone(), mode)
                .auth_key(AuthKey::new(*auth_key))
                .file_size(*size)
                .permissions(permissions(*bits))
                .max_block_size(*max_block_size);
            session.open_file(address, request, sink(station, record))
        }
        UserRequest::WriteBlock {
            handle,
            block,
            data,
        } => session.write_file_block(
            address,
            FileHandle::new(*handle),
            BlockNumber::from_raw(*block),
            data.clone(),
            sink(station, record),
        ),
        UserRequest::CloseFile(handle) => {
            session.close_file(address, FileHandle::new(*handle), sink(station, record))
        }
        UserRequest::FileInfo(path) => {
            session.get_file_info(address, path.clone(), sink(station, record))
        }
        UserRequest::ReadFile {
            path,
            config,
            abort_open,
            abort_block,
        } => {
            let plan = ReaderPlan {
                abort_open: *abort_open,
                abort_block: *abort_block,
            };
            let reader = FuzzFileReader::new(station, plan, record);
            let (config, credentials) = file_read_config(config);
            session.read_file(address, path.clone(), config, credentials, reader)
        }
        UserRequest::ReadDirectory { path, config } => {
            let (config, credentials) = file_read_config(config);
            session.read_directory(
                address,
                path.clone(),
                config,
                credentials,
                sink(station, record),
            )
        }
    }
}
