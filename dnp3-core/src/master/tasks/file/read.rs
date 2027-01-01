// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::*;
use crate::app::FunctionCode;
use crate::app::file::*;
use crate::app::format::write::HeaderWriter;
use crate::app::parse::free_format::FreeFormatVariation;
use crate::app::parse::parser::ObjectHeader;
use crate::app::response::parse::Response;
use crate::master::TaskType;
use crate::master::completion::{Complete, Completions};
use crate::master::error::TaskErrorDetail;
use crate::master::file::{BlockNumber, FileErrorDetail};
use crate::master::tasks::file::directory::{DirectoryReader, DirectoryResult};
use crate::master::tasks::{ResponseTask, SolicitedTask, Step, Task};
use crate::master::{AuthKey, FileCredentials, FileHandle};
use crate::master::{FileAction, FileReadConfig, FileReader, MasterApplication};
use alloc::boxed::Box;
use alloc::string::String;

/// Who receives the file: the user's reader, or a directory read's own, which reports to `D`
enum Reader<F, D> {
    User(Box<F>),
    /// boxed, so a task holding a reader of the user's isn't as large as a directory read's
    Directory(Box<DirectoryReader<D>>),
}

/// The read's reader, until it is told how the read ended
struct FileReaderType<F: FileReader, D: Complete<DirectoryResult>> {
    inner: Option<Reader<F, D>>,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<F: FileReader, D: Complete<DirectoryResult>> FileReaderType<F, D> {
    /// The user's reader
    fn user(reader: Box<F>) -> Self {
        Self {
            inner: Some(Reader::User(reader)),
        }
    }

    /// The reader of a directory read, which reports to `done`
    fn directory(done: D) -> Self {
        Self {
            inner: Some(Reader::Directory(Box::new(DirectoryReader::new(done)))),
        }
    }

    fn opened(&mut self, size: u32) -> FileAction {
        match self.inner.as_mut() {
            Some(Reader::User(x)) => x.opened(size),
            Some(Reader::Directory(_)) => FileAction::Continue,
            None => FileAction::Abort,
        }
    }

    async fn block_received(&mut self, block_num: u32, data: &[u8]) -> FileAction {
        match self.inner.as_mut() {
            Some(Reader::User(x)) => x.block_received(block_num, data).await,
            Some(Reader::Directory(x)) => {
                x.append(data);
                FileAction::Continue
            }
            None => FileAction::Abort,
        }
    }

    fn aborted(&mut self, err: FileErrorDetail) {
        match self.inner.take() {
            Some(Reader::User(mut x)) => x.aborted(err.into()),
            Some(Reader::Directory(x)) => x.aborted(err.into()),
            None => {}
        }
    }

    fn completed(&mut self) {
        match self.inner.take() {
            Some(Reader::User(mut x)) => x.completed(),
            Some(Reader::Directory(x)) => x.completed(),
            None => {}
        }
    }
}

impl<F: FileReader, D: Complete<DirectoryResult>> Drop for FileReaderType<F, D> {
    fn drop(&mut self) {
        self.aborted(TaskErrorDetail::Shutdown.into());
    }
}

struct Settings<F: FileReader, D: Complete<DirectoryResult>> {
    name: String,
    max_block_size: u16,
    /// the most bytes the read accepts
    max_size: usize,
    reader: FileReaderType<F, D>,
}

#[derive(Copy, Clone)]
struct ReadState {
    handle: FileHandle,
    block: BlockNumber,
    total_rx: usize,
}

impl ReadState {
    fn new(handle: FileHandle) -> Self {
        Self {
            handle,
            block: Default::default(),
            total_rx: 0,
        }
    }

    /// Check that `obj` is the block this state reads, that its size is one the master requested,
    /// and that the bytes received with it don't exceed `max_size`, then record it as received
    fn receive(
        &mut self,
        obj: &Group70Var5,
        max_block_size: u16,
        max_size: usize,
    ) -> Result<(), FileErrorDetail> {
        check_handle(self.handle, obj.file_handle, "READ")?;

        let rx_block = check_block(self.block, obj.block_number, "READ")?;
        check_block_size(rx_block, obj.file_data, max_block_size)?;

        let Some(total_rx) = self.total_rx.checked_add(obj.file_data.len()) else {
            error!("Total rx file data overflow");
            return Err(FileErrorDetail::MaxLengthExceeded);
        };
        if total_rx > max_size {
            warn!("Received bytes ({total_rx}) exceeds configured maximum {max_size}");
            return Err(FileErrorDetail::MaxLengthExceeded);
        }
        self.block = rx_block;
        self.total_rx = total_rx;
        Ok(())
    }

    /// The state that reads the block after the one received, or `None` if it was the last
    fn next(mut self) -> Result<Option<Self>, FileErrorDetail> {
        if self.block.is_last() {
            return Ok(None);
        }
        self.block
            .increment()
            .map_err(|_| FileErrorDetail::BadBlockNum)?;
        Ok(Some(self))
    }
}

/// Check that `block`, holding `data`, is no longer than the `requested` block size, and is the
/// last block if it's empty
///
/// An empty block that isn't the last adds nothing to the file, so the file size limit never ends
/// a read of such blocks: only the block number's range does. The block size the outstation
/// returned at OPEN isn't enforced: any block within the size the master requested fits its
/// buffers.
fn check_block_size(
    block: BlockNumber,
    data: &[u8],
    requested: u16,
) -> Result<(), FileErrorDetail> {
    let len = data.len();
    if len > usize::from(requested) || (len == 0 && !block.is_last()) {
        warn!(
            "File block {} has {len} bytes (requested block size {requested}, last block: {})",
            block.number(),
            block.is_last()
        );
        return Err(FileErrorDetail::BadBlockSize);
    }
    Ok(())
}

/// States of the file transfer
enum State {
    /// Obtain and authentication key using file name and authentication data
    GetAuth(FileCredentials),
    /// Open the file - We might state in this state w/ the default AuthKey if auth not required
    Open(AuthKey),
    /// Read the next block
    Read(ReadState),
    /// Close the file
    ///
    /// If the transfer ended early, this holds the error that ended it, which the reader was
    /// already given, until the CLOSE response arrives
    Close(FileHandle, Option<FileErrorDetail>),
}

/// A read of a file, or of a directory's listing, which reports to `D`
///
/// The reader learns how the transfer ended as soon as it does: after the last data block, before
/// the CLOSE. So a directory read's requester has its listing then, and a session end or removal
/// while the CLOSE waits leaves it that, though the task, whose outcome is the CLOSE's, fails
pub(crate) struct FileReadTask<F: FileReader, D: Complete<DirectoryResult>> {
    /// settings that don't change
    settings: Settings<F, D>,
    /// state of the read operation determines the next action
    state: State,
}

impl<A: MasterApplication, S: Completions>
    From<FileReadTask<A::FileReader, S::Sink<DirectoryResult>>> for Task<A, S>
{
    fn from(value: FileReadTask<A::FileReader, S::Sink<DirectoryResult>>) -> Self {
        Task::Solicited(SolicitedTask::NonRead(FileTask::Read(value).into()))
    }
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<F: FileReader, D: Complete<DirectoryResult>> FileReadTask<F, D> {
    /// Read the file `name` into the user's `reader`, within the file limit of `config`
    pub(crate) fn file(
        name: String,
        config: FileReadConfig,
        reader: Box<F>,
        credentials: Option<FileCredentials>,
    ) -> Self {
        let reader = FileReaderType::user(reader);
        Self::start(name, config, config.file_limit(), reader, credentials)
    }

    /// Read the directory `name` and report its listing to `done`, within the directory limit of
    /// `config`
    pub(crate) fn directory(
        name: String,
        config: FileReadConfig,
        done: D,
        credentials: Option<FileCredentials>,
    ) -> Self {
        let reader = FileReaderType::directory(done);
        Self::start(name, config, config.directory_limit(), reader, credentials)
    }

    fn start(
        name: String,
        config: FileReadConfig,
        max_size: usize,
        reader: FileReaderType<F, D>,
        credentials: Option<FileCredentials>,
    ) -> Self {
        let settings = Settings {
            name,
            max_block_size: config.max_block_size,
            max_size,
            reader,
        };
        let state = match credentials {
            None => State::Open(AuthKey::none()),
            Some(x) => State::GetAuth(x),
        };
        Self { settings, state }
    }

    /// Handle the response to the last request
    // borrowed, since a copy would add 88 bytes to the future of the master's `Input::handle`
    pub(crate) async fn on_response(
        &mut self,
        response: &Response<'_>,
    ) -> Result<Step<()>, FileErrorDetail> {
        let header = response
            .get_only_object_header()
            .map_err(FileErrorDetail::from);

        match self.state {
            State::GetAuth(_) => {
                self.state = State::Open(parse_auth_response(header?)?);
                Ok(Step::Next)
            }
            State::Open(_) => {
                let file = parse_open_response(header?)?;
                if self.settings.reader.opened(file.file_size).is_abort() {
                    warn!("File transfer aborted by user");
                    self.end_early(file.file_handle, FileErrorDetail::AbortByUser);
                } else {
                    self.state = State::Read(ReadState::new(file.file_handle));
                }
                Ok(Step::Next)
            }
            State::Read(rs) => {
                let result = match header {
                    Ok(header) => Self::handle_read_response(&mut self.settings, rs, header).await,
                    Err(err) => Err(err),
                };
                match result {
                    Ok(None) => {
                        self.settings.reader.completed();
                        self.state = State::Close(rs.handle, None);
                    }
                    Ok(Some(rs)) => self.state = State::Read(rs),
                    Err(err) => self.read_failed(rs.handle, err)?,
                }
                Ok(Step::Next)
            }
            State::Close(handle, ref mut early) => {
                let closed = header.and_then(|header| check_close_response(handle, header));
                match early.take() {
                    None => closed.map(Step::Done),
                    Some(err) => closed_early(err, closed).map(Step::Done),
                }
            }
        }
    }

    /// End the transfer because reading a block failed with `err`, which is returned if there's
    /// nothing to close: the outstation reported the error and closed the file
    fn read_failed(
        &mut self,
        handle: FileHandle,
        err: FileErrorDetail,
    ) -> Result<(), FileErrorDetail> {
        if let FileErrorDetail::BadStatus(_) = err {
            return Err(err);
        }
        self.end_early(handle, err);
        Ok(())
    }

    /// Abort the reader with `err`, and close the file once without retries
    fn end_early(&mut self, handle: FileHandle, err: FileErrorDetail) {
        self.settings.reader.aborted(err);
        self.state = State::Close(handle, Some(err));
    }

    /// The state that reads the next block, or `None` if this block was the last
    // an `async fn` would add 56 bytes to the future of the master's `Input::handle`
    fn handle_read_response<'a>(
        settings: &'a mut Settings<F, D>,
        mut rs: ReadState,
        header: ObjectHeader<'a>,
    ) -> impl Future<Output = Result<Option<ReadState>, FileErrorDetail>> + 'a {
        let block = receive_block(settings, &mut rs, header);
        async move {
            let obj = block?;
            if settings
                .reader
                .block_received(rs.block.number(), obj.file_data)
                .await
                .is_abort()
            {
                warn!("File transfer aborted by user");
                return Err(FileErrorDetail::AbortByUser);
            }
            rs.next()
        }
    }
}

/// The block a READ response carries, checked and recorded in `rs` as received
fn receive_block<'a, F: FileReader, D: Complete<DirectoryResult>>(
    settings: &Settings<F, D>,
    rs: &mut ReadState,
    header: ObjectHeader<'a>,
) -> Result<Group70Var5<'a>, FileErrorDetail> {
    let obj = file_block(rs, header)?;
    rs.receive(&obj, settings.max_block_size, settings.max_size)?;
    Ok(obj)
}

/// The block of file data a READ response carries, or the error status the outstation reports
/// instead for the file `rs` reads
fn file_block<'a>(
    rs: &ReadState,
    header: ObjectHeader<'a>,
) -> Result<Group70Var5<'a>, FileErrorDetail> {
    match header {
        ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var5(obj)) => Ok(obj),
        ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var6(obj)) => {
            // An error status means the outstation closed the file (IEEE 1815-2012 4.4.17.1.3,
            // 5.3.8 Rule 13), whatever block number it reports: with BLOCK_SEQ it may report the
            // block it expected
            check_transport_status(rs.handle, &obj, "READ")?;
            warn!("File READ response has a status of success instead of a block");
            Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
        }
        _ => {
            warn!(
                "File READ response contains unexpected variation: {}",
                header.variation()
            );
            Err(TaskErrorDetail::UnexpectedResponseHeaders.into())
        }
    }
}

impl<F: FileReader, D: Complete<DirectoryResult>> ResponseTask for FileReadTask<F, D> {
    type Output = ();
    type Error = FileErrorDetail;

    fn function(&self) -> FunctionCode {
        match self.state {
            State::GetAuth(_) => FunctionCode::AuthenticateFile,
            State::Open(_) => FunctionCode::OpenFile,
            State::Read(_) => FunctionCode::Read,
            State::Close(..) => FunctionCode::CloseFile,
        }
    }

    fn task_type(&self) -> TaskType {
        TaskType::FileRead
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        let result = match &self.state {
            State::GetAuth(auth) => write_auth(auth, writer),
            State::Open(auth) => write_open_read(
                &self.settings.name,
                *auth,
                self.settings.max_block_size,
                writer,
            ),
            State::Read(rs) => write_read(rs.handle, rs.block, writer),
            State::Close(handle, _) => write_close(*handle, writer),
        };
        Ok(result?)
    }

    fn complete(mut self, result: Result<(), FileErrorDetail>) {
        if let Err(err) = result {
            if let State::Close(_, Some(early)) = self.state {
                warn!("Unable to close the file after the transfer ended ({early}): {err}");
            }
            self.settings.reader.aborted(err);
        }
    }
}

/// How a task whose transfer ended early with `err` ends, once the outstation answered the CLOSE
fn closed_early(
    err: FileErrorDetail,
    closed: Result<(), FileErrorDetail>,
) -> Result<(), FileErrorDetail> {
    if let Err(close_err) = closed {
        warn!("Unable to close the file after the transfer ended ({err}): {close_err}");
    }

    match err {
        // the master ended the transfer itself, which only fails the task if the CLOSE fails
        FileErrorDetail::AbortByUser | FileErrorDetail::MaxLengthExceeded => closed,
        FileErrorDetail::BadStatus(_)
        | FileErrorDetail::WrongHandle
        | FileErrorDetail::NoPermission
        | FileErrorDetail::BadBlockNum
        | FileErrorDetail::BadBlockSize
        | FileErrorDetail::Task(_) => Err(err),
    }
}

#[cfg(all(test, dnp3_no_panic, not(any(feature = "tracing", feature = "log"))))]
mod no_panic_steps {
    use super::*;

    impl<F: FileReader, D: Complete<DirectoryResult>> FileReadTask<F, D> {
        /// What [`Self::on_response`] does with `response`, but for passing a block to the
        /// reader, and completing it, which for a directory allocates the listing
        pub(crate) fn run_steps(
            &mut self,
            response: Response<'_>,
        ) -> Result<Step<()>, FileErrorDetail> {
            let header = response
                .get_only_object_header()
                .map_err(FileErrorDetail::from);
            match self.state {
                State::GetAuth(_) => self.state = State::Open(parse_auth_response(header?)?),
                State::Open(_) => {
                    let file = parse_open_response(header?)?;
                    self.state = State::Read(ReadState::new(file.file_handle));
                }
                State::Read(mut rs) => {
                    let block = header.and_then(|x| receive_block(&self.settings, &mut rs, x));
                    match block.and_then(|_| rs.next()) {
                        Ok(Some(rs)) => self.state = State::Read(rs),
                        Ok(None) => self.state = State::Close(rs.handle, None),
                        Err(err) => self.read_failed(rs.handle, err)?,
                    }
                }
                State::Close(handle, early) => {
                    let closed = header.and_then(|x| check_close_response(handle, x));
                    return match early {
                        None => closed,
                        Some(err) => closed_early(err, closed),
                    }
                    .map(Step::Done);
                }
            }
            Ok(Step::Next)
        }
    }
}

#[cfg(test)]
mod tests {
    use scursor::WriteCursor;

    use super::*;
    use crate::app::format::write::HeaderWriter;
    use crate::app::parse::options::ParseOptions;
    use crate::app::parse::parser::ParsedFragment;
    use crate::app::request::file::FreeFormat;
    use crate::app::{FileStatus, FileType, Group70Var4, Group70Var5, Group70Var7, Timestamp};
    use crate::master::NoReader;
    use crate::master::test_fixtures::test_result;
    use crate::util::test_support::ready_now;

    const HANDLE: u32 = 7;

    /// A response carrying one free-format object
    fn response<T: FreeFormat>(object: &T) -> Vec<u8> {
        let mut buffer = [0; 128];
        let mut cursor = WriteCursor::new(&mut buffer);
        cursor.write_bytes(&[0xC0, 0x81, 0x00, 0x00]).unwrap();
        HeaderWriter::new(&mut cursor)
            .write_free_format(object)
            .unwrap();
        cursor.written().to_vec()
    }

    fn status(file_size: u32) -> Vec<u8> {
        response(&Group70Var4 {
            file_handle: HANDLE,
            file_size,
            max_block_size: 1024,
            request_id: 0,
            status_code: FileStatus::Success,
            text: b"",
        })
    }

    async fn respond<F: FileReader, D: Complete<DirectoryResult>>(
        task: &mut FileReadTask<F, D>,
        fragment: &[u8],
    ) -> Result<Step<()>, FileErrorDetail> {
        let response = ParsedFragment::parse(ParseOptions::default(), fragment)
            .unwrap()
            .to_response()
            .unwrap();
        task.on_response(&response).await
    }

    // catches a directory read that reads with the application's file reader, which an
    // application without one can't supply, or whose own reader isn't given the blocks
    // every callback is ready at once, so one poll runs the test
    #[test]
    fn a_directory_read_needs_no_file_reader_of_the_application() {
        ready_now(async {
            let entry = Group70Var7 {
                file_type: FileType::File,
                file_size: 3,
                time_of_creation: Timestamp::new(1),
                permissions: Permissions::default(),
                request_id: 0,
                file_name: "f.txt",
            };
            let mut buffer = [0; 64];
            let mut cursor = WriteCursor::new(&mut buffer);
            entry.write(&mut cursor).unwrap();
            let entries = cursor.written().to_vec();

            let (sink, reply) = test_result();
            let mut task: FileReadTask<NoReader, _> =
                FileReadTask::directory("dir".to_string(), FileReadConfig::new(), sink, None);

            let opened = respond(&mut task, &status(0)).await;
            assert!(matches!(opened, Ok(Step::Next)));
            let block = Group70Var5 {
                file_handle: HANDLE,
                block_number: 0x8000_0000,
                file_data: &entries,
            };
            let read = respond(&mut task, &response(&block)).await;
            assert!(matches!(read, Ok(Step::Next)));
            let closed = respond(&mut task, &status(0)).await;
            assert!(matches!(closed, Ok(Step::Done(()))));
            task.complete(Ok(()));

            let names: Vec<String> = reply
                .try_recv()
                .unwrap()
                .unwrap()
                .into_iter()
                .map(|info| info.name)
                .collect();
            assert_eq!(names, ["f.txt"]);
        });
    }
}
