//! The clipboard: text that the app copies, and text that it pastes.
//!
//! Flust has a data device of its own, on its own event loop, instead of
//! using `smithay-clipboard`, for two reasons:
//!
//! - **A copy can fail, and the app is told.** A compositor ignores the
//!   request to set the clipboard (the *selection*) if it does not like its
//!   serial, and says nothing. What it does say, to the client that has the
//!   keyboard focus, is that there is a new selection. So a copy is only done
//!   once the compositor has offered the app its own text back.
//! - **A paste does not block.** The text comes from the program that copied
//!   it, which may be slow, or hang.
//!
//! The primary selection (what a click of the middle button pastes) is left
//! alone: it is for text that is selected, and Flutter does not say when that
//! happens. Flutter's own Linux embedder does the same.
//!
//! The events come in through `application/clipboard.rs`.
//!
//! Background: <https://forge.lab.vially.dev/vially/flust/issues/61>

use std::{
    cell::RefCell,
    collections::HashMap,
    io::{self, Read, Write},
    process,
    rc::Rc,
    time::{Duration, Instant},
};

use calloop::{
    timer::{TimeoutAction, Timer},
    LoopHandle, PostAction, RegistrationToken,
};
use flust_plugins::platform::{CopyError, Reply};
use smithay_client_toolkit::data_device_manager::{
    data_device::DataDevice, data_offer::SelectionOffer, data_source::CopyPasteSource,
    DataDeviceManagerState, ReadPipe, WritePipe,
};
use thiserror::Error;
use tracing::{debug, warn};
use wayland_backend::client::ObjectId;
use wayland_client::{
    protocol::{wl_data_device::WlDataDevice, wl_data_source::WlDataSource, wl_seat::WlSeat},
    Proxy, QueueHandle,
};

use crate::application::SctkApplicationState;

/// How long the compositor has to offer the app what it copied. It does so
/// right away, or never.
const COPY_TIMEOUT: Duration = Duration::from_secs(1);

/// How long a paste waits for more of the text.
const PASTE_TIMEOUT: Duration = Duration::from_secs(5);

/// The types of text, the best first.
const TEXT_MIME_TYPES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// How much is read or written at once. A pipe that is ready takes this much
/// without blocking.
const CHUNK_SIZE: usize = 4096;

/// A request of Dart's, handled on the event loop, where the application's
/// state is at hand.
pub(crate) enum ClipboardRequest {
    Copy(String, Reply<Result<(), CopyError>>),
    Paste(Reply<Option<String>>),
    HasText(Reply<bool>),
}

#[derive(Debug, Error, PartialEq)]
enum CopyFailure {
    #[error("The compositor has no clipboard")]
    Unsupported,
    #[error("The app has had no keyboard focus or other input yet")]
    NoInput,
    #[error("The app does not have the keyboard focus")]
    NoFocus,
    #[error("The compositor did not put the text in the clipboard")]
    Refused,
}

impl From<CopyFailure> for CopyError {
    fn from(failure: CopyFailure) -> Self {
        CopyError(failure.to_string())
    }
}

/// What decides whether a seat's clipboard can be used.
#[derive(Debug, Default)]
struct SeatInput {
    has_keyboard: bool,
    has_focus: bool,
    /// The serial of the last input.
    serial: Option<u32>,
}

impl SeatInput {
    /// The clipboard is that of the client with the keyboard focus. Without a
    /// keyboard the app can not know whether it has that: it can only try.
    fn may_have_focus(&self) -> bool {
        self.has_focus || !self.has_keyboard
    }

    /// The serial to copy with.
    fn copy_serial(&self) -> Result<u32, CopyFailure> {
        if !self.may_have_focus() {
            return Err(CopyFailure::NoFocus);
        }
        self.serial.ok_or(CopyFailure::NoInput)
    }
}

struct ClipboardSeat {
    device: DataDevice,
    input: SeatInput,
}

/// Text that the app copied. It is here, and not in the clipboard, for as
/// long as it can be pasted.
struct CopiedText {
    copy: u64,
    source: CopyPasteSource,
    text: Rc<str>,
}

/// The copies that the compositor has not confirmed yet, the oldest first.
#[derive(Default)]
struct PendingCopies(Vec<(u64, Reply<Result<(), CopyError>>)>);

impl PendingCopies {
    fn push(&mut self, copy: u64, reply: Reply<Result<(), CopyError>>) {
        self.0.push((copy, reply));
    }

    /// `copy` is in the clipboard. Those before it were, or would have been
    /// replaced by it.
    fn confirm(&mut self, copy: u64) -> Vec<Reply<Result<(), CopyError>>> {
        let later = self.0.partition_point(|(pending, _)| *pending <= copy);
        self.0.drain(..later).map(|(_, reply)| reply).collect()
    }

    fn take(&mut self, copy: u64) -> Option<Reply<Result<(), CopyError>>> {
        let index = self.0.iter().position(|(pending, _)| *pending == copy)?;
        Some(self.0.remove(index).1)
    }
}

pub(crate) struct Clipboard {
    manager: Option<DataDeviceManagerState>,
    qh: QueueHandle<SctkApplicationState>,
    loop_handle: LoopHandle<'static, SctkApplicationState>,
    seats: HashMap<ObjectId, ClipboardSeat>,
    /// The seat of the last input.
    latest_seat: Option<ObjectId>,
    /// How often the app has copied. The number of a copy identifies it.
    copies: u64,
    /// What is in the clipboard, and what was copied last, if the compositor
    /// did not confirm that. It may have it all the same.
    copied: Vec<CopiedText>,
    pending: PendingCopies,
}

impl Clipboard {
    /// Without a `manager`, nothing can be copied or pasted.
    pub(crate) fn new(
        manager: Option<DataDeviceManagerState>,
        qh: QueueHandle<SctkApplicationState>,
        loop_handle: LoopHandle<'static, SctkApplicationState>,
    ) -> Self {
        Self {
            manager,
            qh,
            loop_handle,
            seats: HashMap::new(),
            latest_seat: None,
            copies: 0,
            copied: Vec::new(),
            pending: PendingCopies::default(),
        }
    }

    pub(crate) fn handle(&mut self, request: ClipboardRequest) {
        match request {
            ClipboardRequest::Copy(text, reply) => self.copy(text, reply),
            ClipboardRequest::Paste(reply) => self.paste(reply),
            ClipboardRequest::HasText(reply) => reply(self.text_offer().is_some()),
        }
    }

    pub(crate) fn add_seat(&mut self, seat: &WlSeat) {
        let Some(manager) = &self.manager else {
            return;
        };
        self.seats
            .entry(seat.id())
            .or_insert_with(|| ClipboardSeat {
                device: manager.get_data_device(&self.qh, seat),
                input: SeatInput::default(),
            });
    }

    pub(crate) fn remove_seat(&mut self, seat: &WlSeat) {
        self.seats.remove(&seat.id());
    }

    pub(crate) fn set_has_keyboard(&mut self, seat: &WlSeat, has_keyboard: bool) {
        if let Some(seat) = self.seats.get_mut(&seat.id()) {
            seat.input.has_keyboard = has_keyboard;
            seat.input.has_focus = false;
        }
    }

    pub(crate) fn focus_gained(&mut self, seat: &WlSeat, serial: u32) {
        if let Some(seat) = self.seats.get_mut(&seat.id()) {
            seat.input.has_focus = true;
        }
        self.user_input(seat, serial);
    }

    pub(crate) fn focus_lost(&mut self, seat: &WlSeat) {
        if let Some(seat) = self.seats.get_mut(&seat.id()) {
            seat.input.has_focus = false;
        }
    }

    /// Something happened on `seat` that the app can copy in response to.
    pub(crate) fn user_input(&mut self, seat: &WlSeat, serial: u32) {
        if let Some(clipboard_seat) = self.seats.get_mut(&seat.id()) {
            clipboard_seat.input.serial = Some(serial);
            self.latest_seat = Some(seat.id());
        }
    }

    fn latest_seat(&self) -> Option<&ClipboardSeat> {
        self.seats.get(self.latest_seat.as_ref()?)
    }

    fn copy(&mut self, text: String, reply: Reply<Result<(), CopyError>>) {
        let copy = match self.request_selection(text) {
            Ok(copy) => copy,
            Err(failure) => {
                debug!("not copied: {failure}");
                return reply(Err(failure.into()));
            }
        };
        self.pending.push(copy, reply);

        let timeout = Timer::from_duration(COPY_TIMEOUT);
        let inserted = self.loop_handle.insert_source(timeout, move |_, _, state| {
            state.clipboard().fail(copy);
            TimeoutAction::Drop
        });
        if inserted.is_err() {
            self.fail(copy);
        }
    }

    /// Asks the compositor to put `text` in the clipboard. Returns the number
    /// of the copy.
    fn request_selection(&mut self, text: String) -> Result<u64, CopyFailure> {
        let manager = self.manager.as_ref().ok_or(CopyFailure::Unsupported)?;
        let seat = self.latest_seat().ok_or(CopyFailure::NoInput)?;
        let serial = seat.input.copy_serial()?;

        let copy = self.copies + 1;
        let marker = marker(copy);
        let mime_types = TEXT_MIME_TYPES.into_iter().chain([marker.as_str()]);
        let source = manager.create_copy_paste_source(&self.qh, mime_types);
        source.set_selection(&seat.device, serial);

        self.copies = copy;
        // Only now, as this clears the clipboard if the text is still in it.
        if self.copied.len() > 1 {
            self.copied.pop();
        }
        self.copied.push(CopiedText {
            copy,
            source,
            text: text.into(),
        });
        Ok(copy)
    }

    /// The compositor did not confirm `copy`. Its text is kept: if the app
    /// lost the focus in the meantime, it may be in the clipboard without the
    /// app being told.
    fn fail(&mut self, copy: u64) {
        if let Some(reply) = self.pending.take(copy) {
            debug!("the compositor did not confirm copy {copy}");
            reply(Err(CopyFailure::Refused.into()));
        }
    }

    /// Something was copied, by the app or by another program.
    pub(crate) fn selection_changed(&mut self, device: &WlDataDevice) {
        let Some(offer) = self
            .seats
            .values()
            .find(|seat| seat.device.inner() == device)
            .and_then(|seat| seat.device.data().selection_offer())
        else {
            return;
        };
        let copy = offer.with_mime_types(|offered| {
            self.copied
                .iter()
                .map(|copied| copied.copy)
                .find(|copy| offered.contains(&marker(*copy)))
        });
        let Some(copy) = copy else {
            return;
        };
        self.copied.retain(|copied| copied.copy >= copy);
        for reply in self.pending.confirm(copy) {
            reply(Ok(()));
        }
    }

    /// The text of `source` is not in the clipboard, or not any longer.
    pub(crate) fn cancelled(&mut self, source: &WlDataSource) {
        let index = self
            .copied
            .iter()
            .position(|copied| copied.source.inner() == source);
        if let Some(index) = index {
            let copied = self.copied.remove(index);
            self.fail(copied.copy);
        }
    }

    /// A program pastes what the app copied.
    pub(crate) fn send(&self, source: &WlDataSource, mime_type: &str, pipe: WritePipe) {
        if !TEXT_MIME_TYPES.contains(&mime_type) {
            return;
        }
        let Some(copied) = self
            .copied
            .iter()
            .find(|copied| copied.source.inner() == source)
        else {
            return;
        };

        let text = copied.text.clone();
        let mut written = 0;
        let inserted = self.loop_handle.insert_source(pipe, move |_, file, _| {
            match write_chunk(&**file, &text.as_bytes()[written..]) {
                Ok(count) => written += count,
                Err(err) => {
                    debug!("the text was not pasted: {err}");
                    return PostAction::Remove;
                }
            }
            match written == text.len() {
                true => PostAction::Remove,
                false => PostAction::Continue,
            }
        });
        if let Err(err) = inserted {
            warn!("failed to send what was copied: {err}");
        }
    }

    /// The text that can be pasted, and its type.
    fn text_offer(&self) -> Option<(SelectionOffer, &'static str)> {
        let seat = self.latest_seat()?;
        if !seat.input.may_have_focus() {
            return None;
        }
        let offer = seat.device.data().selection_offer()?;
        let mime_type = offer.with_mime_types(text_mime_type)?;
        Some((offer, mime_type))
    }

    fn paste(&self, reply: Reply<Option<String>>) {
        let Some((offer, mime_type)) = self.text_offer() else {
            return reply(None);
        };
        match offer.receive(mime_type.to_owned()) {
            Ok(pipe) => Paste::start(&self.loop_handle, pipe, reply),
            Err(err) => {
                warn!("failed to read the clipboard: {err}");
                reply(None);
            }
        }
    }
}

/// Text that is being pasted.
struct Paste {
    reply: Reply<Option<String>>,
    received: Vec<u8>,
    /// When some of the text came last.
    last_received: Instant,
    pipe: Option<RegistrationToken>,
}

impl Paste {
    fn start(
        loop_handle: &LoopHandle<'static, SctkApplicationState>,
        pipe: ReadPipe,
        reply: Reply<Option<String>>,
    ) {
        // Taken by what comes first: the end of the text, or the timeout.
        let paste = Rc::new(RefCell::new(Some(Self {
            reply,
            received: Vec::new(),
            last_received: Instant::now(),
            pipe: None,
        })));

        let reading = paste.clone();
        let inserted = loop_handle.insert_source(pipe, move |_, file, _| {
            let result = match reading.borrow_mut().as_mut() {
                Some(paste) => paste.read_chunk(&**file),
                None => return PostAction::Remove,
            };
            let text = match result {
                Ok(false) => return PostAction::Continue,
                Ok(true) => true,
                Err(err) => {
                    warn!("failed to read the clipboard: {err}");
                    false
                }
            };
            // Not borrowed while Dart gets the answer.
            let paste = reading.take();
            if let Some(paste) = paste {
                (paste.reply)(text.then(|| to_text(&paste.received)));
            }
            PostAction::Remove
        });
        match inserted {
            Ok(token) => {
                if let Some(paste) = paste.borrow_mut().as_mut() {
                    paste.pipe = Some(token);
                }
            }
            Err(err) => {
                warn!("failed to read the clipboard: {err}");
                if let Some(paste) = paste.take() {
                    (paste.reply)(None);
                }
                return;
            }
        }

        let timeout = Timer::from_duration(PASTE_TIMEOUT);
        let timer = paste.clone();
        let inserted = loop_handle.insert_source(timeout, move |_, _, state| {
            let deadline = match timer.borrow().as_ref() {
                Some(paste) => paste.last_received + PASTE_TIMEOUT,
                None => return TimeoutAction::Drop,
            };
            if deadline > Instant::now() {
                return TimeoutAction::ToInstant(deadline);
            }
            if let Some(paste) = timer.take() {
                warn!("the program that has the clipboard does not send its text");
                if let Some(pipe) = paste.pipe {
                    state.clipboard().loop_handle.remove(pipe);
                }
                (paste.reply)(None);
            }
            TimeoutAction::Drop
        });
        if let Err(err) = inserted {
            warn!("reading the clipboard without a time limit: {err}");
        }
    }

    /// Reads some of the text. Returns whether that was all of it.
    fn read_chunk(&mut self, mut file: impl Read) -> io::Result<bool> {
        let mut chunk = [0; CHUNK_SIZE];
        match file.read(&mut chunk) {
            Ok(count) => {
                self.received.extend_from_slice(&chunk[..count]);
                self.last_received = Instant::now();
                Ok(count == 0)
            }
            Err(err) if is_transient(&err) => Ok(false),
            Err(err) => Err(err),
        }
    }
}

/// Writes some of `bytes`, and returns how much.
fn write_chunk(mut file: impl Write, bytes: &[u8]) -> io::Result<usize> {
    match file.write(&bytes[..bytes.len().min(CHUNK_SIZE)]) {
        Err(err) if is_transient(&err) => Ok(0),
        result => result,
    }
}

fn is_transient(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

/// A type that only this copy is offered with, to recognize it when the
/// compositor offers it back. Nothing can be pasted as this type.
fn marker(copy: u64) -> String {
    format!("application/x-flust-copy-{}-{copy}", process::id())
}

/// The best type of text among those that are offered.
fn text_mime_type(offered: &[String]) -> Option<&'static str> {
    TEXT_MIME_TYPES
        .into_iter()
        .find(|mime_type| offered.iter().any(|offered| offered == mime_type))
}

/// Text as Flutter wants it. Some programs end lines as in MIME, with CRLF.
fn to_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn copying_takes_input_and_focus() {
        let mut input = SeatInput {
            has_keyboard: true,
            ..Default::default()
        };
        assert_eq!(input.copy_serial(), Err(CopyFailure::NoFocus));

        input.has_focus = true;
        assert_eq!(input.copy_serial(), Err(CopyFailure::NoInput));

        input.serial = Some(7);
        assert_eq!(input.copy_serial(), Ok(7));

        input.has_focus = false;
        assert_eq!(input.copy_serial(), Err(CopyFailure::NoFocus));
    }

    #[test]
    fn copying_works_without_a_keyboard() {
        let input = SeatInput {
            serial: Some(7),
            ..Default::default()
        };
        assert_eq!(input.copy_serial(), Ok(7));
    }

    #[test]
    fn a_copy_confirms_those_before_it() {
        let (sender, replies) = mpsc::channel();
        let mut pending = PendingCopies::default();
        for copy in 1..=3 {
            let sender = sender.clone();
            pending.push(
                copy,
                Box::new(move |result| sender.send((copy, result.is_ok())).unwrap()),
            );
        }

        for reply in pending.confirm(2) {
            reply(Ok(()));
        }
        assert!(pending.take(1).is_none());
        pending.take(3).unwrap()(Err(CopyFailure::Refused.into()));

        let replies: Vec<_> = replies.try_iter().collect();
        assert_eq!(replies, [(1, true), (2, true), (3, false)]);
    }

    #[test]
    fn the_best_type_of_text_is_pasted() {
        let offered = |mime_types: &[&str]| {
            let mime_types: Vec<String> = mime_types.iter().map(ToString::to_string).collect();
            text_mime_type(&mime_types)
        };
        assert_eq!(
            offered(&["text/plain", "text/html", "text/plain;charset=utf-8"]),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(offered(&["text/plain", "UTF8_STRING"]), Some("UTF8_STRING"));
        assert_eq!(offered(&["image/png", "text/html"]), None);
    }

    #[test]
    fn line_ends_are_normalized() {
        assert_eq!(to_text(b"one\r\ntwo\rthree\n"), "one\ntwo\nthree\n");
        assert_eq!(to_text("caf\u{e9}".as_bytes()), "caf\u{e9}");
    }
}
