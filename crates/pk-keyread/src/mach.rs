//! The Mach messages between a CLI and the helper it spawned.
//!
//! Every message received here carries the audit token its sender had when
//! it sent it (the audit trailer). `exec` gives a process a new token, and
//! macOS finds no code for the old one, so a check of a message's token is a
//! check of the image that sent it, whatever the pid runs later.
//!
//! The exchange, each message a fixed size:
//!
//! 1. the CLI registers a port of its own ([`with_registered`]) while it
//!    spawns the helper, which inherits a send right to it
//!    ([`registered_port`]);
//! 2. the helper sends that port a send right to a port of its own
//!    ([`announce`]);
//! 3. the CLI sends the helper's port a request with a reply right to a new
//!    port of its own ([`request`]);
//! 4. the helper answers on the reply right ([`reply`]), once only.

use std::sync::{Mutex, PoisonError};

use zeroize::Zeroizing;

use crate::code::Token;
use crate::Answer;

/// The most a key item may be; a vault's is under 100 bytes.
pub const MAX_ITEM: usize = 4096;

const ANNOUNCE_ID: i32 = 0x706b_0001;
const REQUEST_ID: i32 = 0x706b_0002;
const REPLY_ID: i32 = 0x706b_0003;

// mach/message.h and mach/port.h.
const MACH_MSG_TYPE_MOVE_SEND_ONCE: u32 = 18;
const MACH_MSG_TYPE_COPY_SEND: u32 = 19;
const MACH_MSG_TYPE_MAKE_SEND: u32 = 20;
const MACH_MSG_TYPE_MAKE_SEND_ONCE: u32 = 21;
const MACH_MSG_TYPE_PORT_SEND: u32 = 17;
const MACH_MSG_TYPE_PORT_SEND_ONCE: u32 = 18;
const MACH_MSGH_BITS_COMPLEX: u32 = 0x8000_0000;
const MACH_MSG_PORT_DESCRIPTOR: u32 = 0;
const MACH_SEND_MSG: i32 = 0x1;
const MACH_RCV_MSG: i32 = 0x2;
const MACH_SEND_TIMEOUT: i32 = 0x10;
const MACH_RCV_TIMEOUT: i32 = 0x100;
/// `MACH_RCV_TRAILER_TYPE(MACH_MSG_TRAILER_FORMAT_0) |
/// MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT)`.
const MACH_RCV_TRAILER_AUDIT: i32 = 3 << 24;
const MACH_PORT_RIGHT_RECEIVE: u32 = 1;
/// `MACH_RCV_TIMED_OUT`.
pub const TIMED_OUT: i32 = 0x1000_4003;
/// How long a send may wait for room in a queue.
const SEND_WAIT_MS: u32 = 5_000;

extern "C" {
    static mach_task_self_: u32;
    fn mach_msg(
        msg: *mut Header,
        option: i32,
        send_size: u32,
        rcv_size: u32,
        rcv_name: u32,
        timeout: u32,
        notify: u32,
    ) -> i32;
    fn mach_port_allocate(task: u32, right: u32, name: *mut u32) -> i32;
    fn mach_port_insert_right(task: u32, name: u32, right: u32, disposition: u32) -> i32;
    fn mach_port_mod_refs(task: u32, name: u32, right: u32, delta: i32) -> i32;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
    fn mach_ports_register(task: u32, ports: *const u32, count: u32) -> i32;
    fn mach_ports_lookup(task: u32, ports: *mut *mut u32, count: *mut u32) -> i32;
    fn vm_deallocate(task: u32, address: usize, size: usize) -> i32;
}

fn task() -> u32 {
    // SAFETY: set by the runtime before main, never written after.
    unsafe { mach_task_self_ }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Header {
    bits: u32,
    size: u32,
    remote: u32,
    local: u32,
    voucher: u32,
    id: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Announce {
    header: Header,
    descriptors: u32,
    port: u32,
    pad1: u32,
    /// `pad2:16, disposition:8, type:8`.
    kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Request {
    header: Header,
}

#[repr(C)]
struct Reply {
    header: Header,
    answer: u32,
    len: u32,
    data: [u8; MAX_ITEM],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AuditTrailer {
    kind: u32,
    size: u32,
    seqno: u32,
    sender: [u32; 2],
    audit: [u32; 8],
}

#[repr(C)]
struct Received<M> {
    msg: M,
    trailer: AuditTrailer,
}

/// A receive right in this task, destroyed on drop.
pub struct ReceiveRight(u32);

impl ReceiveRight {
    pub fn new() -> Result<ReceiveRight, i32> {
        let mut name = 0;
        // SAFETY: `name` receives the new right's name.
        let kr = unsafe { mach_port_allocate(task(), MACH_PORT_RIGHT_RECEIVE, &mut name) };
        if kr != 0 {
            return Err(kr);
        }
        Ok(ReceiveRight(name))
    }
}

impl Drop for ReceiveRight {
    fn drop(&mut self) {
        // SAFETY: this right is owned here and named nowhere else.
        unsafe { mach_port_mod_refs(task(), self.0, MACH_PORT_RIGHT_RECEIVE, -1) };
    }
}

/// A send or send-once right in this task, released on drop unless sent.
pub struct SendRight(u32);

impl Drop for SendRight {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: one user reference, owned here.
            unsafe { mach_port_deallocate(task(), self.0) };
        }
    }
}

static REGISTERING: Mutex<()> = Mutex::new(());

/// Run `spawn` with `port` as this task's first registered port, so that a
/// child it spawns inherits a send right to it, then put back what was
/// registered before. A child spawned by another thread meanwhile gets the
/// right too; it can send nothing the [`Token`] checks would accept.
pub fn with_registered<T>(port: &ReceiveRight, spawn: impl FnOnce() -> T) -> Result<T, i32> {
    let _one = REGISTERING.lock().unwrap_or_else(PoisonError::into_inner);
    let before = lookup()?;
    // SAFETY: a send right is made for the registration, which copies it,
    // and released after; `before` holds the earlier rights for the
    // re-registration, which copies them in turn.
    unsafe {
        let kr = mach_port_insert_right(task(), port.0, port.0, MACH_MSG_TYPE_MAKE_SEND);
        if kr != 0 {
            return Err(kr);
        }
        let kr = mach_ports_register(task(), [port.0].as_ptr(), 1);
        mach_port_deallocate(task(), port.0);
        if kr != 0 {
            return Err(kr);
        }
    }
    let out = spawn();
    // SAFETY: as above.
    unsafe {
        mach_ports_register(task(), before.as_ptr(), before.len() as u32);
        for name in before {
            if name != 0 {
                mach_port_deallocate(task(), name);
            }
        }
    }
    Ok(out)
}

fn lookup() -> Result<Vec<u32>, i32> {
    let mut array: *mut u32 = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: on success `array` holds `count` names in memory this task
    // owns and frees here.
    unsafe {
        let kr = mach_ports_lookup(task(), &mut array, &mut count);
        if kr != 0 {
            return Err(kr);
        }
        let names = std::slice::from_raw_parts(array, count as usize).to_vec();
        vm_deallocate(
            task(),
            array as usize,
            count as usize * std::mem::size_of::<u32>(),
        );
        Ok(names)
    }
}

/// The helper's side of step 1: the port its spawner registered.
pub fn registered_port() -> Option<SendRight> {
    let names = lookup().ok()?;
    let mut names = names.into_iter();
    let first = names.next().filter(|&n| n != 0);
    for rest in names.filter(|&n| n != 0) {
        drop(SendRight(rest));
    }
    first.map(SendRight)
}

fn send<M>(msg: &mut M, header: impl FnOnce(&mut M) -> &mut Header) -> Result<(), i32> {
    let size = std::mem::size_of::<M>() as u32;
    let h = header(msg);
    h.size = size;
    // SAFETY: `h` heads a message of `size` bytes.
    let kr = unsafe {
        mach_msg(
            h,
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            size,
            0,
            0,
            SEND_WAIT_MS,
            0,
        )
    };
    if kr != 0 {
        return Err(kr);
    }
    Ok(())
}

/// Receive one `M` on `port`, `None` waiting for ever; with its sender's
/// token. Anything not exactly an `M` with id `id` is an error.
fn receive<M>(
    buf: &mut Received<M>,
    port: &ReceiveRight,
    id: i32,
    timeout_ms: Option<u32>,
) -> Result<Token, i32> {
    let mut option = MACH_RCV_MSG | MACH_RCV_TRAILER_AUDIT;
    if timeout_ms.is_some() {
        option |= MACH_RCV_TIMEOUT;
    }
    let header = buf as *mut Received<M> as *mut Header;
    // SAFETY: `buf` is a `Received<M>`, which starts with a header and has
    // room for an `M` and the audit trailer.
    let kr = unsafe {
        mach_msg(
            header,
            option,
            0,
            std::mem::size_of::<Received<M>>() as u32,
            port.0,
            timeout_ms.unwrap_or(0),
            0,
        )
    };
    if kr != 0 {
        return Err(kr);
    }
    // SAFETY: the kernel wrote a header there.
    let h = unsafe { *header };
    let trailer = buf.trailer;
    if h.id != id
        || h.size as usize != std::mem::size_of::<M>()
        || trailer.kind != 0
        || (trailer.size as usize) < std::mem::size_of::<AuditTrailer>()
    {
        return Err(-1);
    }
    Ok(Token::from_words(trailer.audit))
}

/// Step 2, by the helper: send `to` a right to `mine`.
pub fn announce(to: &SendRight, mine: &ReceiveRight) -> Result<(), i32> {
    let mut msg = Announce {
        header: Header {
            bits: MACH_MSG_TYPE_COPY_SEND | MACH_MSGH_BITS_COMPLEX,
            remote: to.0,
            id: ANNOUNCE_ID,
            ..Header::default()
        },
        descriptors: 1,
        port: mine.0,
        pad1: 0,
        kind: (MACH_MSG_PORT_DESCRIPTOR << 24) | (MACH_MSG_TYPE_MAKE_SEND << 16),
    };
    send(&mut msg, |m| &mut m.header)
}

/// Step 2, by the CLI: the helper's port, and the token that sent it.
pub fn receive_announcement(on: &ReceiveRight, timeout_ms: u32) -> Result<(SendRight, Token), i32> {
    let mut buf = Received {
        msg: Announce::default(),
        trailer: AuditTrailer::default(),
    };
    let token = receive(&mut buf, on, ANNOUNCE_ID, Some(timeout_ms));
    let msg = buf.msg;
    let carried =
        (msg.header.bits & MACH_MSGH_BITS_COMPLEX != 0 && msg.descriptors == 1).then_some(msg.port);
    let right = carried.map(SendRight);
    let token = token?;
    let kind_ok = msg.kind >> 24 == MACH_MSG_PORT_DESCRIPTOR
        && (msg.kind >> 16) & 0xff == MACH_MSG_TYPE_PORT_SEND;
    match right {
        Some(right) if kind_ok && right.0 != 0 => Ok((right, token)),
        _ => Err(-1),
    }
}

/// Step 3, by the CLI: ask `helper`, for the answer on `reply_on`.
pub fn request(helper: &SendRight, reply_on: &ReceiveRight) -> Result<(), i32> {
    let mut msg = Request {
        header: Header {
            bits: MACH_MSG_TYPE_COPY_SEND | (MACH_MSG_TYPE_MAKE_SEND_ONCE << 8),
            remote: helper.0,
            local: reply_on.0,
            id: REQUEST_ID,
            ..Header::default()
        },
    };
    send(&mut msg, |m| &mut m.header)
}

/// Step 3, by the helper: the right to answer on, and the token that asked.
pub fn receive_request(on: &ReceiveRight, timeout_ms: u32) -> Result<(SendRight, Token), i32> {
    let mut buf = Received {
        msg: Request::default(),
        trailer: AuditTrailer::default(),
    };
    let token = receive(&mut buf, on, REQUEST_ID, Some(timeout_ms));
    let h = buf.msg.header;
    let right = SendRight(h.remote);
    let token = token?;
    if h.bits & 0x1f != MACH_MSG_TYPE_PORT_SEND_ONCE || right.0 == 0 {
        return Err(-1);
    }
    Ok((right, token))
}

/// Step 4, by the helper: `answer`, and for [`Answer::Found`] `key`. The
/// message buffer is zeroed after.
pub fn reply(to: SendRight, answer: Answer, key: &[u8]) -> Result<(), i32> {
    if key.len() > MAX_ITEM {
        return Err(-1);
    }
    let mut msg = Box::new(Reply {
        header: Header {
            bits: MACH_MSG_TYPE_MOVE_SEND_ONCE,
            remote: to.0,
            id: REPLY_ID,
            ..Header::default()
        },
        answer: answer.code() as u32,
        len: key.len() as u32,
        data: [0; MAX_ITEM],
    });
    msg.data[..key.len()].copy_from_slice(key);
    let sent = send(&mut *msg, |m| &mut m.header);
    if sent.is_ok() {
        // Moved into the message.
        std::mem::forget(to);
    }
    for b in msg.data.iter_mut() {
        // SAFETY: a byte of a live buffer.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    sent
}

/// Step 4, by the CLI: the answer and its key bytes, and the token that
/// sent them. `None` waits for ever: the helper may be showing a dialog, and
/// if it exits the reply right dies and macOS sends a notice instead.
pub fn receive_reply(
    on: &ReceiveRight,
    timeout_ms: Option<u32>,
) -> Result<(Answer, Zeroizing<Vec<u8>>, Token), i32> {
    let mut buf = Box::new(Received {
        msg: Reply {
            header: Header::default(),
            answer: 0,
            len: 0,
            data: [0; MAX_ITEM],
        },
        trailer: AuditTrailer::default(),
    });
    let token = receive(&mut buf, on, REPLY_ID, timeout_ms);
    let len = buf.msg.len as usize;
    let answer = Answer::from_code(buf.msg.answer as i32);
    let key = Zeroizing::new(buf.msg.data[..len.min(MAX_ITEM)].to_vec());
    for b in buf.msg.data.iter_mut() {
        // SAFETY: a byte of a live buffer.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    let token = token?;
    match answer {
        Some(Answer::Found) if len > 0 && len <= MAX_ITEM => Ok((Answer::Found, key, token)),
        Some(answer) if answer != Answer::Found && len == 0 => {
            Ok((answer, Zeroizing::new(Vec::new()), token))
        }
        _ => Err(-1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_with_the_senders_token() {
        let me = crate::code::token_of(std::process::id()).unwrap();
        let cli = ReceiveRight::new().unwrap();
        let helper = ReceiveRight::new().unwrap();
        let reg = with_registered(&cli, || registered_port().unwrap()).unwrap();
        announce(&reg, &helper).unwrap();
        let (to_helper, token) = receive_announcement(&cli, 1000).unwrap();
        assert_eq!(token, me);
        let reply_on = ReceiveRight::new().unwrap();
        request(&to_helper, &reply_on).unwrap();
        let (answer_to, token) = receive_request(&helper, 1000).unwrap();
        assert_eq!(token, me);
        reply(answer_to, Answer::Found, b"synthetic").unwrap();
        let (answer, key, token) = receive_reply(&reply_on, Some(1000)).unwrap();
        assert_eq!(
            (answer, &key[..], token),
            (Answer::Found, &b"synthetic"[..], me)
        );
    }

    #[test]
    fn a_dropped_reply_right_is_no_answer() {
        let helper = ReceiveRight::new().unwrap();
        // SAFETY: a send right for the test's own port.
        unsafe { mach_port_insert_right(task(), helper.0, helper.0, MACH_MSG_TYPE_MAKE_SEND) };
        let to_helper = SendRight(helper.0);
        let reply_on = ReceiveRight::new().unwrap();
        request(&to_helper, &reply_on).unwrap();
        let (answer_to, _) = receive_request(&helper, 1000).unwrap();
        drop(answer_to);
        assert!(receive_reply(&reply_on, Some(1000)).is_err());
        assert_eq!(receive_reply(&reply_on, Some(10)).err(), Some(TIMED_OUT));
        std::mem::forget(to_helper);
    }
}
