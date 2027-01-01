// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links what the master makes of the responses to its one-shot requests and its file reads, with
//! requests and responses the compiler can't know.
//!
//! Checked:
//!
//! - [`one_shot`]: `OneShotRequest::parse` for dead-bands, generic requests, restarts, and the file
//!   requests that authenticate, open, close and write a block
//! - [`file_info`]: the descriptor of a file
//! - [`file_read`]: every response of a file or directory read, in any state and with any size limit
//! - [`directory`]: reading every entry of a directory's listing
//!
//! Not checked: converting a file's descriptor or a directory's entries to what the requester gets,
//! and collecting a directory's blocks, which allocate; the calls to a file's reader. Only built
//! without logging, since the check can't see into a logger.

use core::hint::black_box;

use super::Source;
use super::files::{block_number, credentials, file_handle, open_mode, permissions};
use super::requests::dead_band_header;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::response::parse::Response;
use crate::master::completion::Complete;
use crate::master::tasks::empty_response::EmptyResponseRequest;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::directory::{DirectoryResult, read_entries};
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::read::FileReadTask;
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::{OneShotRequest, RequestError};
use crate::master::{FileReadConfig, NoReader, OpenFileRequest};

/// A requester that only takes its result
struct Requester;

impl Complete<DirectoryResult> for Requester {
    fn complete(self, result: DirectoryResult) {
        black_box(result.is_ok());
    }
}

type FileRead = FileReadTask<NoReader, Requester>;

#[no_panic::no_panic]
fn one_shot<R: OneShotRequest>(request: &R, response: Response<'_>) {
    let result = request.parse(response);
    black_box(result.map_err(|err| err.task_error()).is_ok());
}

#[no_panic::no_panic]
fn file_info(response: Response<'_>) {
    black_box(GetFileInfoRequest::descriptor(response).is_ok());
}

#[no_panic::no_panic]
fn file_read(task: &mut FileRead, response: Response<'_>) {
    black_box(task.run_steps(response).is_ok());
}

#[no_panic::no_panic]
fn directory(data: &[u8]) {
    let entries = read_entries(data, |entry| {
        black_box(entry);
    });
    black_box(entries.is_ok());
}

/// Call `check` with a response from the input, if it is one
fn with_response<F: FnOnce(Response<'_>)>(source: &mut Source, check: F) {
    let data = source.bytes();
    let options = ParseOptions {
        parse_zero_length_strings: source.bool(),
    };
    if let Ok(fragment) = ParsedFragment::parse(options, &data)
        && let Ok(response) = fragment.to_response()
    {
        check(response);
    }
}

fn one_shot_with_response<R: OneShotRequest>(request: &R, source: &mut Source) {
    with_response(source, |response| one_shot(request, response));
}

fn file_config(source: &mut Source) -> FileReadConfig {
    FileReadConfig::new()
        .max_block_size(source.u16())
        .max_file_size(source.len())
}

/// A directory's read, which takes the same steps as a file's
fn file_read_task(source: &mut Source) -> FileRead {
    let (name, config) = (source.string(), file_config(source));
    let credentials = source.bool().then(|| credentials(source));
    FileRead::directory(name, config, Requester, credentials)
}

fn responses(source: &mut Source) {
    let dead_bands = EmptyResponseRequest::DeadBands(source.many(dead_band_header));
    one_shot_with_response(&dead_bands, source);
    one_shot_with_response(&RestartType::ColdRestart, source);

    let auth = AuthFileRequest {
        credentials: credentials(source),
    };
    one_shot_with_response(&auth, source);
    let open = OpenFileRequest::new(source.string(), open_mode(source), permissions(source));
    one_shot_with_response(&open, source);
    let close = CloseFileRequest {
        handle: file_handle(source),
    };
    one_shot_with_response(&close, source);
    let block = WriteBlockRequest {
        handle: file_handle(source),
        block_number: block_number(source),
        block_data: source.bytes(),
    };
    one_shot_with_response(&block, source);

    with_response(source, file_info);
    directory(&source.bytes());

    let mut task = file_read_task(source);
    while source.bool() {
        with_response(source, |response| file_read(black_box(&mut task), response));
    }
}

#[test]
fn responses_to_the_master_with_unknown_input() {
    let data = black_box(super::input());
    responses(&mut Source(&data));
}
