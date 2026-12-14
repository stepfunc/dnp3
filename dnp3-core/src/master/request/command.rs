// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec;
use alloc::vec::Vec;

use crate::app::control::{
    CommandObject, CommandStatus, Group12Var1, Group41Var1, Group41Var2, Group41Var3, Group41Var4,
};
use crate::app::format::write::HeaderWriter;
use crate::app::gen::prefixed::PrefixedVariation;
use crate::app::parse::count::CountSequence;
use crate::app::parse::parser::{HeaderCollection, ObjectHeader};
use crate::app::parse::prefix::Prefix;
use crate::app::parse::traits::Index;
use crate::master::error::{BadEncoding, CommandResponseError, TaskErrorDetail};

/// Controls how a command request is issued
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CommandMode {
    /// Master will use the `DIRECT_OPERATE` function code in a single request/response
    DirectOperate,
    /// Master will use the `SELECT` function code followed by `OPERATE` in two pass request/response
    SelectBeforeOperate,
}

/// A header of commands with a one-byte or two-byte count and index prefix
#[derive(Clone)]
pub(crate) enum CommandHeader {
    U8(CommandItems<u8>),
    U16(CommandItems<u16>),
}

/// The commands in a header, by object type
#[derive(Clone)]
pub(crate) enum CommandItems<I> {
    G12V1(Vec<(Group12Var1, I)>),
    G41V1(Vec<(Group41Var1, I)>),
    G41V2(Vec<(Group41Var2, I)>),
    G41V3(Vec<(Group41Var3, I)>),
    G41V4(Vec<(Group41Var4, I)>),
}

/// A command object that `CommandBuilder` adds to a header of its type
pub(crate) trait Command: CommandObject {
    /// a header of `items`
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I>;

    /// the items of `header` if it's of this type
    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>>;
}

/// An index width that `CommandBuilder` addresses commands with
pub(crate) trait CommandIndex: Index {
    /// a header of `items`
    fn header(items: CommandItems<Self>) -> CommandHeader;

    /// the items of `header` if it has this index width
    fn items(header: &mut CommandHeader) -> Option<&mut CommandItems<Self>>;
}

impl Command for Group12Var1 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G12V1(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G12V1(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var1 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V1(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V1(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var2 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V2(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V2(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var3 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V3(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V3(items) => Some(items),
            _ => None,
        }
    }
}

impl Command for Group41Var4 {
    fn header<I>(items: Vec<(Self, I)>) -> CommandItems<I> {
        CommandItems::G41V4(items)
    }

    fn items<I>(header: &mut CommandItems<I>) -> Option<&mut Vec<(Self, I)>> {
        match header {
            CommandItems::G41V4(items) => Some(items),
            _ => None,
        }
    }
}

impl CommandIndex for u8 {
    fn header(items: CommandItems<Self>) -> CommandHeader {
        CommandHeader::U8(items)
    }

    fn items(header: &mut CommandHeader) -> Option<&mut CommandItems<Self>> {
        match header {
            CommandHeader::U8(items) => Some(items),
            CommandHeader::U16(_) => None,
        }
    }
}

impl CommandIndex for u16 {
    fn header(items: CommandItems<Self>) -> CommandHeader {
        CommandHeader::U16(items)
    }

    fn items(header: &mut CommandHeader) -> Option<&mut CommandItems<Self>> {
        match header {
            CommandHeader::U8(_) => None,
            CommandHeader::U16(items) => Some(items),
        }
    }
}

/// Collection of command headers sent from the master API
pub struct CommandHeaders {
    headers: Vec<CommandHeader>,
}

impl core::fmt::Debug for CommandHeaders {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CommandHeaders")
            .field("num_headers", &self.headers.len())
            .finish()
    }
}

impl CommandHeaders {
    pub(crate) fn single(header: CommandHeader) -> Self {
        Self {
            headers: vec![header],
        }
    }

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        for header in self.headers.iter() {
            header.validate()?;
        }

        for header in self.headers.iter() {
            header.write(writer)?;
        }

        Ok(())
    }

    pub(crate) fn compare(&self, headers: HeaderCollection) -> Result<(), CommandResponseError> {
        let mut iter = headers.iter();

        for sent in &self.headers {
            match iter.next() {
                None => return Err(CommandResponseError::HeaderCountMismatch),
                Some(received) => sent.compare(received)?,
            }
        }

        if iter.next().is_some() {
            return Err(CommandResponseError::HeaderCountMismatch);
        }

        Ok(())
    }
}

/// Builder object used to create a [CommandHeaders]
#[derive(Clone)]
pub struct CommandBuilder {
    headers: Vec<CommandHeader>,
    partial: Option<CommandHeader>,
}

impl core::fmt::Debug for CommandBuilder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CommandBuilder")
            .field("num_headers", &self.headers.len())
            .finish_non_exhaustive()
    }
}

/// Trait that provides builder support for a particular command type
pub trait CommandSupport<T> {
    /// add a command using one byte addressing
    fn add_u8(&mut self, command: T, index: u8);
    /// add a command using two byte addressing
    fn add_u16(&mut self, command: T, index: u16);
    /// construct a `CommandHeaders` instance consisting of single command with one byte addressing
    fn single_header_u8(command: T, index: u8) -> CommandHeaders;
    /// construct a `CommandHeaders` instance consisting of single command with two byte addressing
    fn single_header_u16(command: T, index: u16) -> CommandHeaders;
}

impl CommandBuilder {
    /// construct a new `CommandBuilder` instance
    pub fn new() -> Self {
        Self {
            headers: Vec::new(),
            partial: None,
        }
    }

    /// Manually complete any partially built header.
    ///
    /// This allows for building multiple headers of the same type,
    /// e.g. two g12v1 values in two separate headers
    pub fn finish_header(&mut self) {
        if let Some(header) = self.partial.take() {
            self.headers.push(header);
        }
    }

    /// Add the command to the partial header if it has the same type and index width, otherwise
    /// finish that header and start another
    fn push<C: Command, I: CommandIndex>(&mut self, command: C, index: I) {
        if let Some(items) = self.partial.as_mut().and_then(I::items).and_then(C::items) {
            items.push((command, index));
        } else {
            self.finish_header();
            self.partial = Some(CommandHeader::new(command, index));
        }
    }

    /// Consume the instance and return a fully built `CommandHeaders`
    pub fn build(mut self) -> CommandHeaders {
        self.finish_header();
        CommandHeaders {
            headers: self.headers,
        }
    }
}

impl CommandSupport<Group12Var1> for CommandBuilder {
    fn add_u8(&mut self, command: Group12Var1, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group12Var1, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group12Var1, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group12Var1, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var1> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var1, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var1, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var1, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var1, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var2> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var2, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var2, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var2, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var2, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var3> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var3, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var3, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var3, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var3, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl CommandSupport<Group41Var4> for CommandBuilder {
    fn add_u8(&mut self, command: Group41Var4, index: u8) {
        self.push(command, index);
    }

    fn add_u16(&mut self, command: Group41Var4, index: u16) {
        self.push(command, index);
    }

    fn single_header_u8(command: Group41Var4, index: u8) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }

    fn single_header_u16(command: Group41Var4, index: u16) -> CommandHeaders {
        CommandHeaders::single(CommandHeader::new(command, index))
    }
}

impl Default for CommandBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandHeader {
    /// a header of one command
    pub(crate) fn new<C: Command, I: CommandIndex>(command: C, index: I) -> Self {
        I::header(C::header(vec![(command, index)]))
    }

    fn validate(&self) -> Result<(), BadEncoding> {
        match self {
            CommandHeader::U8(items) => items.validate(),
            CommandHeader::U16(items) => items.validate(),
        }
    }

    pub(crate) fn write(&self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match self {
            CommandHeader::U8(items) => items.write(writer),
            CommandHeader::U16(items) => items.write(writer),
        }
    }

    pub(crate) fn compare(&self, response: ObjectHeader) -> Result<(), CommandResponseError> {
        match (self, response) {
            (CommandHeader::U8(items), ObjectHeader::CountAndPrefix8(_, objects)) => {
                items.compare(objects)
            }
            (CommandHeader::U16(items), ObjectHeader::CountAndPrefix16(_, objects)) => {
                items.compare(objects)
            }
            _ => Err(CommandResponseError::HeaderTypeMismatch),
        }
    }
}

impl<I: Index> CommandItems<I> {
    fn validate(&self) -> Result<(), BadEncoding> {
        match self {
            CommandItems::G12V1(items) => {
                match items.iter().find(|(x, _)| !x.code.is_canonical()) {
                    Some((x, _)) => Err(BadEncoding::ControlCode(x.code)),
                    None => Ok(()),
                }
            }
            CommandItems::G41V1(_)
            | CommandItems::G41V2(_)
            | CommandItems::G41V3(_)
            | CommandItems::G41V4(_) => Ok(()),
        }
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), scursor::WriteError> {
        match self {
            CommandItems::G12V1(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V1(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V2(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V3(items) => writer.write_prefixed_items(items.iter()),
            CommandItems::G41V4(items) => writer.write_prefixed_items(items.iter()),
        }
    }

    fn compare(&self, response: PrefixedVariation<I>) -> Result<(), CommandResponseError> {
        match (self, response) {
            (CommandItems::G12V1(items), PrefixedVariation::Group12Var1(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V1(items), PrefixedVariation::Group41Var1(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V2(items), PrefixedVariation::Group41Var2(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V3(items), PrefixedVariation::Group41Var3(seq)) => {
                compare_items(seq, items)
            }
            (CommandItems::G41V4(items), PrefixedVariation::Group41Var4(seq)) => {
                compare_items(seq, items)
            }
            _ => Err(CommandResponseError::HeaderTypeMismatch),
        }
    }
}

fn compare_items<V, I>(
    seq: CountSequence<'_, Prefix<I, V>>,
    sent: &[(V, I)],
) -> Result<(), CommandResponseError>
where
    V: CommandObject,
    I: Index,
{
    let mut received = seq.iter();

    for item in sent {
        match received.next() {
            None => return Err(CommandResponseError::ObjectCountMismatch),
            Some(x) => {
                if x.value.status() != CommandStatus::Success {
                    return Err(CommandResponseError::BadStatus(x.value.status()));
                }
                if x.index != item.1 || !x.value.echoes(&item.0) {
                    return Err(CommandResponseError::ObjectValueMismatch);
                }
            }
        }
    }

    if received.next().is_some() {
        return Err(CommandResponseError::ObjectCountMismatch);
    }

    Ok(())
}
