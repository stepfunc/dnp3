// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use super::*;
use crate::app::file::*;
use crate::app::parse::parser::Response;
use crate::app::FunctionCode;
use crate::master::file::{BlockNumber, FileErrorKind};
use crate::master::tasks::file::directory::DirectoryReader;
use crate::master::tasks::{NonReadTask, ResponseTask, SolicitedTask, Step, Task};
use crate::master::TaskType;
use crate::master::{
    FileAction, FileError, FileMode, FileReadConfig, FileReader, MasterApplication,
};

/// Who receives the file: the user's reader, or a directory read's own
enum Reader<F> {
    User(F),
    /// boxed, so a task holding a reader of the user's isn't as large as a directory read's
    Directory(Box<DirectoryReader>),
}

impl<F: FileReader> FileReader for Reader<F> {
    fn opened(&mut self, size: u32) -> FileAction {
        match self {
            Self::User(x) => x.opened(size),
            Self::Directory(x) => x.opened(size),
        }
    }

    async fn block_received(&mut self, block_num: u32, data: &[u8]) -> FileAction {
        match self {
            Self::User(x) => x.block_received(block_num, data).await,
            Self::Directory(x) => x.block_received(block_num, data).await,
        }
    }

    fn aborted(&mut self, err: FileError) {
        match self {
            Self::User(x) => x.aborted(err),
            Self::Directory(x) => x.aborted(err),
        }
    }

    fn completed(&mut self) {
        match self {
            Self::User(x) => x.completed(),
            Self::Directory(x) => x.completed(),
        }
    }
}

/// The read's reader, until it is told how the read ended
pub(crate) struct FileReaderType<F: FileReader> {
    inner: Option<Reader<F>>,
}

impl<F: FileReader> FileReaderType<F> {
    /// The user's reader
    pub(crate) fn user(reader: F) -> Self {
        Self {
            inner: Some(Reader::User(reader)),
        }
    }

    /// The reader of a directory read
    pub(crate) fn directory(reader: DirectoryReader) -> Self {
        Self {
            inner: Some(Reader::Directory(Box::new(reader))),
        }
    }

    fn opened(&mut self, size: u32) -> FileAction {
        match self.inner.as_mut() {
            Some(x) => x.opened(size),
            None => FileAction::Abort,
        }
    }

    async fn block_received(&mut self, block_num: u32, data: &[u8]) -> FileAction {
        match self.inner.as_mut() {
            Some(x) => x.block_received(block_num, data).await,
            None => FileAction::Abort,
        }
    }

    fn aborted(&mut self, err: FileErrorKind) {
        if let Some(mut x) = self.inner.take() {
            x.aborted(err.into());
        }
    }

    fn completed(&mut self) {
        if let Some(mut x) = self.inner.take() {
            x.completed();
        }
    }
}

impl<F: FileReader> Drop for FileReaderType<F> {
    fn drop(&mut self) {
        self.aborted(TaskErrorKind::Shutdown.into());
    }
}

pub(crate) struct Settings<F: FileReader> {
    pub(crate) name: Filename,
    pub(crate) config: FileReadConfig,
    pub(crate) reader: FileReaderType<F>,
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
    Close(FileHandle, Option<FileErrorKind>),
}

pub(crate) struct FileReadTask<F: FileReader> {
    /// settings that don't change
    settings: Settings<F>,
    /// state of the read operation determines the next action
    state: State,
}

impl<A: MasterApplication> From<FileReadTask<A::FileReader>> for Task<A> {
    fn from(value: FileReadTask<A::FileReader>) -> Self {
        Task::Solicited(SolicitedTask::NonRead(NonReadTask::FileRead(value)))
    }
}

impl<F: FileReader> FileReadTask<F> {
    fn new(settings: Settings<F>, state: State) -> Self {
        Self { settings, state }
    }

    pub(crate) fn start(
        file_name: String,
        config: FileReadConfig,
        reader: FileReaderType<F>,
        credentials: Option<FileCredentials>,
    ) -> Self {
        let settings = Settings {
            name: Filename(file_name),
            config,
            reader,
        };
        let state = match credentials {
            None => State::Open(AuthKey::none()),
            Some(x) => State::GetAuth(x),
        };
        Self::new(settings, state)
    }

    /// Abort the reader with `err`, and close the file once without retries
    fn end_early(&mut self, handle: FileHandle, err: FileErrorKind) {
        self.settings.reader.aborted(err);
        self.state = State::Close(handle, Some(err));
    }

    /// The state that reads the next block, or `None` if this block was the last
    async fn handle_read_response(
        settings: &mut Settings<F>,
        rs: ReadState,
        header: ObjectHeader<'_>,
    ) -> Result<Option<ReadState>, FileErrorKind> {
        let obj = match header {
            ObjectHeader::FreeFormat(FreeFormatVariation::Group70Var5(obj)) => obj,
            _ => {
                tracing::warn!(
                    "File READ response contains unexpected variation: {}",
                    header.variation()
                );
                return Err(TaskErrorKind::UnexpectedResponseHeaders.into());
            }
        };

        if obj.file_handle != u32::from(rs.handle) {
            tracing::warn!(
                "File READ response has handle {:#010X}, expected {:#010X}",
                obj.file_handle,
                u32::from(rs.handle)
            );
            return Err(FileErrorKind::WrongHandle);
        }

        let rx_block = BlockNumber::new(obj.block_number);

        if rx_block.bottom_bits() != rs.block.bottom_bits() {
            tracing::warn!(
                "Expected file block {} but received block {}",
                rs.block.bottom_bits(),
                rx_block.bottom_bits()
            );
            return Err(FileErrorKind::BadBlockNum);
        }

        let new_total = match rs.total_rx.checked_add(obj.file_data.len()) {
            None => {
                tracing::error!("Total rx file data overflow");
                return Err(FileErrorKind::MaxLengthExceeded);
            }
            Some(x) => x,
        };

        if new_total > settings.config.max_file_size {
            tracing::warn!(
                "Received bytes ({new_total}) exceeds configured maximum {}",
                settings.config.max_file_size
            );
            return Err(FileErrorKind::MaxLengthExceeded);
        }

        if settings
            .reader
            .block_received(rx_block.bottom_bits(), obj.file_data)
            .await
            .is_abort()
        {
            tracing::warn!("File transfer aborted by user");
            return Err(FileErrorKind::AbortByUser);
        }

        Ok(if rx_block.is_last() {
            None
        } else {
            let mut block = BlockNumber::new(obj.block_number);
            block.increment().map_err(|_| FileErrorKind::BadBlockNum)?;

            Some(ReadState {
                handle: rs.handle,
                block,
                total_rx: new_total,
            })
        })
    }
}

impl<F: FileReader> ResponseTask for FileReadTask<F> {
    type Output = ();
    type Error = FileErrorKind;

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

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        let result = match &self.state {
            State::GetAuth(auth) => write_auth(auth, writer),
            State::Open(auth) => write_open(
                &self.settings.name.0,
                *auth,
                Permissions::default(),
                0,
                FileMode::Read,
                self.settings.config.max_block_size,
                writer,
            ),
            State::Read(rs) => write_read(rs.handle, rs.block, writer),
            State::Close(handle, _) => write_close(*handle, writer),
        };
        Ok(result?)
    }

    async fn on_response(&mut self, response: Response<'_>) -> Result<Step<()>, FileErrorKind> {
        let header = response
            .get_only_object_header()
            .map_err(FileErrorKind::from);

        match self.state {
            State::GetAuth(_) => {
                self.state = State::Open(parse_auth_response(header?)?);
                Ok(Step::Next)
            }
            State::Open(_) => {
                let file = parse_open_response(header?)?;
                if self.settings.reader.opened(file.file_size).is_abort() {
                    tracing::warn!("File transfer aborted by user");
                    self.end_early(file.file_handle, FileErrorKind::AbortByUser);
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
                    Err(err) => self.end_early(rs.handle, err),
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

    fn complete(mut self, result: Result<(), FileErrorKind>) {
        if let Err(err) = result {
            if let State::Close(_, Some(early)) = self.state {
                tracing::warn!(
                    "Unable to close the file after the transfer ended ({early}): {err}"
                );
            }
            self.settings.reader.aborted(err);
        }
    }
}

/// How a task whose transfer ended early with `err` ends, once the outstation answered the CLOSE
fn closed_early(
    err: FileErrorKind,
    closed: Result<(), FileErrorKind>,
) -> Result<(), FileErrorKind> {
    if let Err(close_err) = closed {
        tracing::warn!("Unable to close the file after the transfer ended ({err}): {close_err}");
    }

    match err {
        // the master ended the transfer itself, which only fails the task if the CLOSE fails
        FileErrorKind::AbortByUser | FileErrorKind::MaxLengthExceeded => closed,
        FileErrorKind::BadStatus(_)
        | FileErrorKind::WrongHandle
        | FileErrorKind::NoPermission
        | FileErrorKind::BadBlockNum
        | FileErrorKind::Task(_) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use scursor::WriteCursor;

    use super::*;
    use crate::app::format::free_format::FreeFormat;
    use crate::app::format::write::HeaderWriter;
    use crate::app::parse::options::ParseOptions;
    use crate::app::parse::parser::ParsedFragment;
    use crate::app::{FileType, Group70Var4, Group70Var5, Group70Var7, Timestamp};
    use crate::master::build_task;
    use crate::master::promise::Promise;
    use crate::master::test_fixtures::NullHandler;
    use crate::master::DirReadConfig;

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
            text: "",
        })
    }

    async fn respond<F: FileReader>(
        task: &mut FileReadTask<F>,
        fragment: &[u8],
    ) -> Result<Step<()>, FileErrorKind> {
        let response = ParsedFragment::parse(ParseOptions::default(), fragment)
            .unwrap()
            .to_response()
            .unwrap();
        task.on_response(response).await
    }

    // catches a directory read that reads with the application's file reader, which an
    // application without one can't supply, or whose own reader isn't given the blocks
    #[tokio::test]
    async fn a_directory_read_needs_no_file_reader_of_the_application() {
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

        let (promise, mut reply) = Promise::one_shot();
        let task: Task<NullHandler> =
            build_task::read_directory("dir".to_string(), DirReadConfig::default(), None, promise);
        let Task::Solicited(SolicitedTask::NonRead(NonReadTask::FileRead(mut task))) = task else {
            panic!("not a file read");
        };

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
    }
}
