//! One TCP connection, client side (active open), as a state machine: segments
//! in, segments out, a clock. [`crate::stack::Stack`] puts the segments into IP
//! packets.
//!
//! * **Opening and closing:** the three-way handshake, FIN in both directions,
//!   RST (refused, reset), a short TIME-WAIT.
//! * **Sending:** a byte buffer, the peer's window and MSS, retransmission with
//!   a doubling timeout (go-back-N), fast retransmit after 3 duplicate ACKs,
//!   zero-window probes.
//! * **Receiving:** in-order data, a few out-of-order segments kept for later,
//!   a window sized to the network cards' 16-entry receive rings.
//!
//! Not done: listening for connections, window scaling, timestamps, selective
//! ACK, and real congestion control (at most [`MAX_FLIGHT`] bytes are in the
//! air, which suits small requests, not large uploads).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

pub const FIN: u8 = 0x01;
pub const SYN: u8 = 0x02;
pub const RST: u8 = 0x04;
pub const PSH: u8 = 0x08;
pub const ACK: u8 = 0x10;

/// Our maximum segment size: 1500 bytes of Ethernet payload minus the IPv4 and TCP headers.
pub const MSS: usize = 1460;
/// What a peer that says nothing accepts (RFC 9293).
const DEFAULT_PEER_MSS: usize = 536;
/// The receive buffer, and so the largest window we offer.
pub const RECV_WINDOW: usize = 8 * MSS;
/// The most unacknowledged data we send.
pub const MAX_FLIGHT: usize = 8 * MSS;
/// The most data [`Conn::send`] holds.
const SEND_BUFFER: usize = 64 * 1024;
const RTO_MS: u64 = 1_000;
const RTO_MAX_MS: u64 = 8_000;
const CONNECT_RETRIES: u8 = 3;
const RETRIES: u8 = 6;
const TIME_WAIT_MS: u64 = 2_000;
const FIN_WAIT_2_MS: u64 = 10_000;
const MAX_OUT_OF_ORDER: usize = 8;

/// A segment to send; the stack adds the ports and addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    /// The MSS option (only on a SYN).
    pub mss: Option<u16>,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    SynSent,
    Established,
    FinWait1,
    FinWait2,
    Closing,
    TimeWait,
    CloseWait,
    LastAck,
    Closed,
}

/// `a` comes after `b` in sequence space (which wraps).
fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

pub struct Conn {
    state: State,
    error: Option<&'static str>,
    /// Oldest unacknowledged sequence number.
    snd_una: u32,
    /// One past the highest sequence number ever sent.
    snd_max: u32,
    snd_wnd: usize,
    peer_mss: usize,
    /// Data from `snd_una` on: first the part in flight, then the part not sent yet.
    tx: VecDeque<u8>,
    sent: usize,
    fin_queued: bool,
    fin_sent: bool,
    rcv_nxt: u32,
    rx: Vec<u8>,
    out_of_order: Vec<(u32, Vec<u8>)>,
    fin_received: bool,
    rto: u64,
    timer: Option<u64>,
    retries: u8,
    dup_acks: u8,
    /// When TIME-WAIT or FIN-WAIT-2 ends.
    expires: u64,
}

impl Conn {
    /// Starts a connection with initial sequence number `iss`: returns it and the SYN.
    pub fn connect(iss: u32, now: u64) -> (Self, Segment) {
        let c = Conn {
            state: State::SynSent,
            error: None,
            snd_una: iss,
            snd_max: iss.wrapping_add(1),
            snd_wnd: 0,
            peer_mss: DEFAULT_PEER_MSS,
            tx: VecDeque::new(),
            sent: 0,
            fin_queued: false,
            fin_sent: false,
            rcv_nxt: 0,
            rx: Vec::new(),
            out_of_order: Vec::new(),
            fin_received: false,
            rto: RTO_MS,
            timer: Some(now + RTO_MS),
            retries: 0,
            dup_acks: 0,
            expires: 0,
        };
        let syn = c.syn();
        (c, syn)
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Why the connection ended, if it ended badly.
    pub fn error(&self) -> Option<&'static str> {
        self.error
    }

    /// The peer has sent its last byte (what is buffered can still be read).
    pub fn peer_closed(&self) -> bool {
        self.fin_received
    }

    fn window(&self) -> u16 {
        (RECV_WINDOW - self.rx.len()) as u16
    }

    fn syn(&self) -> Segment {
        Segment { seq: self.snd_una, ack: 0, flags: SYN, window: self.window(), mss: Some(MSS as u16), payload: Vec::new() }
    }

    fn segment(&self, seq: u32, flags: u8, payload: Vec<u8>) -> Segment {
        Segment { seq, ack: self.rcv_nxt, flags, window: self.window(), mss: None, payload }
    }

    /// A bare acknowledgement of everything received.
    fn ack_now(&self) -> Segment {
        self.segment(self.snd_max, ACK, Vec::new())
    }

    fn fail(&mut self, why: &'static str) {
        self.state = State::Closed;
        self.error = Some(why);
        self.timer = None;
    }

    /// Queues data to send; returns how many bytes were taken.
    pub fn send(&mut self, data: &[u8], now: u64, out: &mut Vec<Segment>) -> usize {
        if self.fin_queued || !matches!(self.state, State::SynSent | State::Established | State::CloseWait) {
            return 0;
        }
        let n = data.len().min(SEND_BUFFER - self.tx.len());
        self.tx.extend(&data[..n]);
        self.output(now, out);
        n
    }

    /// Everything received so far.
    pub fn take(&mut self, out: &mut Vec<Segment>) -> Vec<u8> {
        let was_small = (self.window() as usize) < MSS;
        let data = core::mem::take(&mut self.rx);
        // Tell a peer we had stopped that there is room again.
        if was_small && !self.fin_received && matches!(self.state, State::Established | State::FinWait1 | State::FinWait2) {
            out.push(self.ack_now());
        }
        data
    }

    /// No more data from us: a FIN follows what is queued.
    pub fn close(&mut self, now: u64, out: &mut Vec<Segment>) {
        match self.state {
            State::SynSent => self.state = State::Closed,
            State::Established | State::CloseWait => {
                self.fin_queued = true;
                self.output(now, out);
            }
            _ => {}
        }
    }

    /// Drops the connection at once, telling the peer with a RST if it is still open.
    pub fn abort(&mut self, out: &mut Vec<Segment>) {
        if !matches!(self.state, State::Closed | State::TimeWait | State::SynSent) {
            out.push(self.segment(self.snd_max, RST | ACK, Vec::new()));
        }
        self.state = State::Closed;
        self.timer = None;
    }

    /// Sends whatever the windows allow.
    fn output(&mut self, now: u64, out: &mut Vec<Segment>) {
        if !matches!(self.state, State::Established | State::CloseWait | State::FinWait1 | State::Closing | State::LastAck) {
            return;
        }
        let limit = self.snd_wnd.min(MAX_FLIGHT);
        while self.sent < self.tx.len() && self.sent < limit {
            let n = self.peer_mss.min(self.tx.len() - self.sent).min(limit - self.sent);
            let data: Vec<u8> = self.tx.range(self.sent..self.sent + n).copied().collect();
            let seq = self.snd_una.wrapping_add(self.sent as u32);
            self.sent += n;
            out.push(self.segment(seq, ACK | PSH, data));
        }
        if self.fin_queued && !self.fin_sent && self.sent == self.tx.len() {
            out.push(self.segment(self.snd_una.wrapping_add(self.sent as u32), FIN | ACK, Vec::new()));
            self.fin_sent = true;
            match self.state {
                State::Established => self.state = State::FinWait1,
                State::CloseWait => self.state = State::LastAck,
                _ => {}
            }
        }
        let end = self.snd_una.wrapping_add(self.sent as u32 + self.fin_sent as u32);
        if after(end, self.snd_max) {
            self.snd_max = end;
        }
        // Something to be acknowledged, or data stuck behind a closed window.
        if self.timer.is_none() && (self.snd_max != self.snd_una || !self.tx.is_empty()) {
            self.timer = Some(now + self.rto);
        }
    }

    /// Starts again from the oldest unacknowledged byte.
    fn rewind(&mut self, now: u64, out: &mut Vec<Segment>) {
        self.sent = 0;
        self.fin_sent = false;
        self.output(now, out);
    }

    /// One segment from the peer (already checksum-checked and matched to this connection).
    #[allow(clippy::too_many_arguments)]
    pub fn on_segment(&mut self, seq: u32, ack: u32, flags: u8, window: u16, mss: Option<u16>, payload: &[u8], now: u64, out: &mut Vec<Segment>) {
        match self.state {
            State::Closed => return,
            State::SynSent => {
                let acks_syn = flags & ACK != 0 && ack == self.snd_max;
                if flags & RST != 0 {
                    if acks_syn {
                        self.fail("connection refused");
                    }
                    return;
                }
                if !acks_syn || flags & SYN == 0 {
                    return;
                }
                self.snd_una = ack;
                self.rcv_nxt = seq.wrapping_add(1);
                self.snd_wnd = window as usize;
                self.peer_mss = mss.map_or(DEFAULT_PEER_MSS, |m| (m as usize).clamp(64, MSS));
                self.state = State::Established;
                self.timer = None;
                self.retries = 0;
                self.rto = RTO_MS;
                out.push(self.ack_now());
                self.output(now, out);
                return;
            }
            _ => {}
        }

        if flags & RST != 0 {
            // Only a RST that fits the window counts (a stale or forged one does not).
            if seq.wrapping_sub(self.rcv_nxt) <= RECV_WINDOW as u32 {
                if self.state == State::TimeWait {
                    self.state = State::Closed;
                } else {
                    self.fail("connection reset by the other side");
                }
            }
            return;
        }
        if flags & SYN != 0 {
            out.push(self.ack_now()); // a repeated SYN-ACK: our ACK was lost
            return;
        }
        if flags & ACK == 0 {
            return;
        }

        // ---- What it acknowledges ----
        let mut resend = false;
        let mut fin_acked = false;
        if after(ack, self.snd_max) {
            out.push(self.ack_now());
            return;
        }
        if after(ack, self.snd_una) {
            let advanced = ack.wrapping_sub(self.snd_una) as usize;
            // The FIN is the one sequence number past the data.
            fin_acked = self.fin_queued && advanced == self.tx.len() + 1;
            let data = advanced.min(self.tx.len());
            self.tx.drain(..data);
            self.sent = self.sent.saturating_sub(data);
            if fin_acked {
                self.fin_sent = true;
            }
            self.snd_una = ack;
            self.snd_wnd = window as usize;
            self.retries = 0;
            self.dup_acks = 0;
            self.rto = RTO_MS;
            self.timer = (self.snd_max != self.snd_una).then_some(now + RTO_MS);
        } else if ack == self.snd_una {
            if payload.is_empty() && window as usize == self.snd_wnd && self.snd_max != self.snd_una && flags & FIN == 0 {
                self.dup_acks = self.dup_acks.saturating_add(1);
                resend = self.dup_acks == 3;
            }
            self.snd_wnd = window as usize;
            if window == 0 {
                self.retries = 0; // it is alive, just full
            }
        }

        // ---- Its data ----
        let mut answer = !payload.is_empty() || flags & FIN != 0;
        let mut data_end = seq.wrapping_add(payload.len() as u32);
        if !payload.is_empty() && !self.fin_received {
            if after(seq, self.rcv_nxt) {
                let fits = seq.wrapping_sub(self.rcv_nxt) as usize + payload.len() <= RECV_WINDOW;
                if fits && self.out_of_order.len() < MAX_OUT_OF_ORDER && !self.out_of_order.iter().any(|s| s.0 == seq) {
                    self.out_of_order.push((seq, payload.to_vec()));
                }
            } else {
                self.accept(seq, payload);
                // Anything kept from earlier that now fits.
                while let Some(i) = self.out_of_order.iter().position(|s| !after(s.0, self.rcv_nxt)) {
                    let (s, data) = self.out_of_order.swap_remove(i);
                    if after(s.wrapping_add(data.len() as u32), data_end) {
                        data_end = s.wrapping_add(data.len() as u32);
                    }
                    self.accept(s, &data);
                }
            }
        } else if payload.is_empty() && seq != self.rcv_nxt && flags & FIN == 0 && after(self.rcv_nxt, seq) {
            answer = true; // a keep-alive or window probe
        }

        // ---- Its FIN ----
        // Only once every byte before it has arrived; otherwise the peer sends it again.
        let fin_at = seq.wrapping_add(payload.len() as u32);
        if flags & FIN != 0 && !self.fin_received && fin_at == self.rcv_nxt {
            self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
            self.fin_received = true;
            self.out_of_order.clear();
            match self.state {
                State::Established => self.state = State::CloseWait,
                State::FinWait1 => self.state = State::Closing,
                State::FinWait2 => {
                    self.state = State::TimeWait;
                    self.expires = now + TIME_WAIT_MS;
                }
                _ => {}
            }
        }

        // ---- Our FIN was acknowledged ----
        if fin_acked {
            self.timer = None;
            match self.state {
                State::FinWait1 => {
                    self.state = State::FinWait2;
                    self.expires = now + FIN_WAIT_2_MS;
                }
                State::Closing => {
                    self.state = State::TimeWait;
                    self.expires = now + TIME_WAIT_MS;
                }
                State::LastAck => self.state = State::Closed,
                _ => {}
            }
        }

        if answer {
            out.push(self.ack_now());
        }
        if resend {
            self.rewind(now, out);
        } else {
            self.output(now, out);
        }
    }

    /// Takes the new part of in-order data, as far as the buffer has room.
    fn accept(&mut self, seq: u32, data: &[u8]) {
        let old = self.rcv_nxt.wrapping_sub(seq) as usize;
        if old >= data.len() {
            return;
        }
        let new = &data[old..];
        let n = new.len().min(RECV_WINDOW - self.rx.len());
        self.rx.extend_from_slice(&new[..n]);
        self.rcv_nxt = self.rcv_nxt.wrapping_add(n as u32);
    }

    /// Timers. Call every few milliseconds.
    pub fn poll(&mut self, now: u64, out: &mut Vec<Segment>) {
        if matches!(self.state, State::TimeWait | State::FinWait2) && now >= self.expires {
            self.state = State::Closed;
            self.timer = None;
        }
        if self.timer.is_none_or(|at| now < at) || self.state == State::Closed {
            return;
        }
        self.retries += 1;
        let limit = if self.state == State::SynSent { CONNECT_RETRIES } else { RETRIES };
        if self.retries > limit {
            self.fail("timed out (no answer)");
            return;
        }
        self.rto = (self.rto * 2).min(RTO_MAX_MS);
        self.timer = Some(now + self.rto);
        if self.state == State::SynSent {
            out.push(self.syn());
        } else if self.snd_wnd == 0 && !self.tx.is_empty() {
            // Probe a closed window with one byte, so a lost window update cannot stall us.
            out.push(self.segment(self.snd_una, ACK, alloc::vec![self.tx[0]]));
            self.sent = 1;
            if after(self.snd_una.wrapping_add(1), self.snd_max) {
                self.snd_max = self.snd_una.wrapping_add(1);
            }
        } else {
            self.rewind(now, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISS: u32 = 0xFFFF_FF00; // the sequence numbers wrap during the tests
    const PEER: u32 = 5000;

    fn feed(c: &mut Conn, seq: u32, ack: u32, flags: u8, window: u16, payload: &[u8], now: u64) -> Vec<Segment> {
        let mut out = Vec::new();
        c.on_segment(seq, ack, flags, window, (flags & SYN != 0).then_some(1000), payload, now, &mut out);
        out
    }

    fn open(window: u16) -> Conn {
        let (mut c, syn) = Conn::connect(ISS, 0);
        assert_eq!((syn.seq, syn.flags, syn.mss), (ISS, SYN, Some(1460)));
        let out = feed(&mut c, PEER, ISS.wrapping_add(1), SYN | ACK, window, b"", 10);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].flags, out[0].seq, out[0].ack), (ACK, ISS.wrapping_add(1), PEER + 1));
        assert_eq!(c.state(), State::Established);
        c
    }

    /// Our sequence number `n` bytes into the data.
    fn mine(n: u32) -> u32 {
        ISS.wrapping_add(1 + n)
    }

    #[test]
    fn send_segments_by_mss_and_window_across_the_wrap() {
        let mut c = open(2500);
        let data: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
        let mut out = Vec::new();
        assert_eq!(c.send(&data, 20, &mut out), 3000);
        assert_eq!(out.iter().map(|s| s.payload.len()).collect::<Vec<_>>(), [1000, 1000, 500]);
        assert_eq!(out[2].seq, mine(2000));
        // The ACK opens the window again and the rest goes.
        let more = feed(&mut c, PEER + 1, mine(2500), ACK, 2500, b"", 30);
        assert_eq!(more.len(), 1);
        assert_eq!((more[0].seq, &more[0].payload[..]), (mine(2500), &data[2500..]));
        assert!(feed(&mut c, PEER + 1, mine(3000), ACK, 2500, b"", 40).is_empty());
        // Everything acknowledged: no timer is left running.
        let mut late = Vec::new();
        c.poll(100_000, &mut late);
        assert!(late.is_empty());
        assert_eq!(c.state(), State::Established);
    }

    #[test]
    fn receive_in_order_out_of_order_and_duplicates() {
        let mut c = open(8000);
        let a = mine(0);
        let out = feed(&mut c, PEER + 1, a, ACK | PSH, 8000, b"abc", 20);
        assert_eq!(out[0].ack, PEER + 4);
        // A hole: kept, and answered with the old ACK.
        let out = feed(&mut c, PEER + 7, a, ACK, 8000, b"ghi", 21);
        assert_eq!(out[0].ack, PEER + 4);
        // A repeat of old data changes nothing.
        feed(&mut c, PEER + 1, a, ACK, 8000, b"abc", 22);
        // The hole is filled (overlapping what we have).
        let out = feed(&mut c, PEER + 3, a, ACK, 8000, b"cdef", 23);
        assert_eq!(out[0].ack, PEER + 10);
        assert_eq!(c.take(&mut Vec::new()), b"abcdefghi");
    }

    #[test]
    fn a_full_receive_buffer_closes_the_window_and_take_reopens_it() {
        let mut c = open(8000);
        let chunk = [7u8; MSS];
        let mut last = Vec::new();
        for i in 0..9u32 {
            last = feed(&mut c, PEER + 1 + i * MSS as u32, mine(0), ACK, 8000, &chunk, 20);
        }
        assert_eq!(last[0].window, 0);
        assert_eq!(last[0].ack, PEER + 1 + RECV_WINDOW as u32, "the ninth segment was refused");
        let mut out = Vec::new();
        assert_eq!(c.take(&mut out).len(), RECV_WINDOW);
        assert_eq!(out[0].window as usize, RECV_WINDOW, "a window update is sent");
    }

    #[test]
    fn lost_data_is_sent_again_and_gives_up_in_the_end() {
        let mut c = open(8000);
        let mut out = Vec::new();
        c.send(b"hello", 0, &mut out);
        out.clear();
        c.poll(999, &mut out);
        assert!(out.is_empty());
        c.poll(1000, &mut out);
        assert_eq!((out[0].seq, &out[0].payload[..]), (mine(0), &b"hello"[..]));
        let mut t = 1000;
        while c.state() != State::Closed && t < 200_000 {
            t += 100;
            c.poll(t, &mut out);
        }
        assert_eq!(c.error(), Some("timed out (no answer)"));
        assert_eq!(out.len(), RETRIES as usize);
    }

    #[test]
    fn three_duplicate_acks_resend_at_once() {
        let mut c = open(8000);
        let mut out = Vec::new();
        c.send(&[1u8; 3000], 0, &mut out);
        assert!(feed(&mut c, PEER + 1, mine(0), ACK, 8000, b"", 1).is_empty());
        assert!(feed(&mut c, PEER + 1, mine(0), ACK, 8000, b"", 2).is_empty());
        let again = feed(&mut c, PEER + 1, mine(0), ACK, 8000, b"", 3);
        assert_eq!(again.len(), 3);
        assert_eq!(again[0].seq, mine(0));
    }

    #[test]
    fn a_closed_window_is_probed() {
        let mut c = open(0);
        let mut out = Vec::new();
        c.send(b"xy", 0, &mut out);
        assert!(out.is_empty());
        c.poll(1000, &mut out);
        assert_eq!(out[0].payload, b"x");
        let rest = feed(&mut c, PEER + 1, mine(1), ACK, 100, b"", 1001);
        assert_eq!(rest[0].payload, b"y");
    }

    #[test]
    fn refused_reset_and_a_stray_rst_ignored() {
        let (mut c, _) = Conn::connect(ISS, 0);
        feed(&mut c, 0, ISS, RST | ACK, 0, b"", 1);
        assert_eq!(c.state(), State::SynSent, "a RST that does not acknowledge our SYN is ignored");
        feed(&mut c, 0, ISS.wrapping_add(1), RST | ACK, 0, b"", 2);
        assert_eq!(c.error(), Some("connection refused"));
        let mut c = open(100);
        feed(&mut c, PEER + 100_000, 0, RST, 0, b"", 3);
        assert_eq!(c.state(), State::Established);
        feed(&mut c, PEER + 1, 0, RST, 0, b"", 4);
        assert_eq!(c.state(), State::Closed);
    }

    #[test]
    fn the_peer_closes_first() {
        let mut c = open(8000);
        let out = feed(&mut c, PEER + 1, mine(0), ACK | FIN, 8000, b"bye", 20);
        assert_eq!((c.state(), out[0].ack), (State::CloseWait, PEER + 5));
        assert!(c.peer_closed());
        assert_eq!(c.take(&mut Vec::new()), b"bye");
        let mut out = Vec::new();
        c.close(30, &mut out);
        assert_eq!((c.state(), out[0].flags, out[0].seq), (State::LastAck, FIN | ACK, mine(0)));
        feed(&mut c, PEER + 5, mine(1), ACK, 8000, b"", 40);
        assert_eq!((c.state(), c.error()), (State::Closed, None));
    }

    #[test]
    fn we_close_first() {
        let mut c = open(8000);
        let mut out = Vec::new();
        c.send(b"GET", 0, &mut out);
        c.close(0, &mut out);
        assert_eq!((c.state(), out.len()), (State::FinWait1, 2));
        assert_eq!(c.send(b"more", 0, &mut out), 0, "nothing after close");
        feed(&mut c, PEER + 1, mine(4), ACK, 8000, b"", 10);
        assert_eq!(c.state(), State::FinWait2);
        let last = feed(&mut c, PEER + 1, mine(4), ACK | FIN, 8000, b"ok", 20);
        assert_eq!((c.state(), last[0].ack), (State::TimeWait, PEER + 4));
        // A repeated FIN is acknowledged again.
        assert_eq!(feed(&mut c, PEER + 1, mine(4), ACK | FIN, 8000, b"ok", 30)[0].ack, PEER + 4);
        c.poll(2100, &mut Vec::new());
        assert_eq!(c.state(), State::Closed);
    }
}
