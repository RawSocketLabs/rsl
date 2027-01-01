//! RTCP reports use the source's RTP clock and confirmed packet counts.

use std::io;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use media::rtp::{Sender, SenderReport};

use super::random;

/// One reporting source and the media clock its reports describe.
pub(super) struct Control {
    /// A fresh Base64 name for this session, independent of its SSRC.
    cname: [u8; 16],

    /// The RTP timestamp at the session's monotonic origin.
    initial: u32,

    /// Sampling clock advertised for this stream.
    rate: u32,

    /// Space for a complete compound datagram, reused between reports.
    bytes: Vec<u8>,
}

impl Control {
    pub(super) fn new(initial: u32, rate: u32) -> io::Result<Self> {
        // RFC 7022 §§4.2 and 5. Never put a username or hostname on the wire.
        let mut cname = [0; 16];
        STANDARD
            .encode_slice(random::<12>()?, &mut cname)
            .map_err(|_| io::Error::other("could not encode the RTCP canonical name"))?;
        Ok(Self {
            cname,
            initial,
            rate,
            bytes: Vec::new(),
        })
    }

    pub(super) fn encode(
        &mut self,
        sender: &Sender,
        unix: Duration,
        elapsed: Duration,
        last: bool,
    ) -> Result<&[u8], media::rtp::Error> {
        let timestamp = SenderReport::rtp_at(self.initial, self.rate, elapsed);
        let report = sender.report(
            SenderReport::ntp_from_unix(unix),
            timestamp,
            str::from_utf8(&self.cname).expect("Base64 is ASCII"),
        )?;
        let compound = if last { report.goodbye() } else { report };
        compound.write(&mut self.bytes)?;
        Ok(&self.bytes)
    }
}

pub(super) fn jitter() -> io::Result<u32> {
    random().map(u32::from_be_bytes)
}

#[cfg(test)]
mod tests {
    use media::rtp::Mp2t;

    use super::super::schedule::{Action, Schedule};
    use super::*;

    #[test]
    fn opus_reports_advance_on_the_audio_clock() {
        let sender = Sender::new(7, 8);
        let mut control = Control {
            cname: *b"abcdefghijklmnop",
            initial: u32::MAX - 2000,
            rate: media::OpusStream::CLOCK_RATE,
            bytes: Vec::new(),
        };
        let elapsed = Duration::from_millis(110);
        let stamp = control.initial.wrapping_add(5280);
        let packet = control.encode(&sender, elapsed, elapsed, true).unwrap();
        assert_eq!(&packet[16..20], &stamp.to_be_bytes());
    }

    #[test]
    fn a_periodic_report_excludes_the_packet_waiting_at_its_deadline() {
        let mut sender = Sender::new(7, 123);
        let mut data = Vec::new();
        let first = Mp2t::new(42, &[0x47; 188]).unwrap();
        first.prepare(&mut sender, &mut data).unwrap().sent();
        let second = Mp2t::new(225_042, &[0x47; 376]).unwrap();
        let pending = second.prepare(&mut sender, &mut data).unwrap();
        let mut control = Control {
            cname: *b"abcdefghijklmnop",
            initial: 42,
            rate: Mp2t::CLOCK_RATE,
            bytes: Vec::new(),
        };
        let mut schedule = Schedule::new(1 << 31);
        schedule.sent(Duration::ZERO);
        let due = Duration::from_millis(2500);
        assert_eq!(schedule.action(due, due), Action::Report);
        let report = control.encode(pending.sender(), due, due, false).unwrap();
        assert_eq!(report.len(), 56);
        assert_eq!(&report[16..20], &225_042_u32.to_be_bytes());
        assert_eq!(&report[20..28], &[0, 0, 0, 1, 0, 0, 0, 188]);
        assert_eq!(&report[38..54], b"abcdefghijklmnop");
        schedule.reported(due, 0);
        assert_eq!(schedule.action(due, due), Action::Media);
        pending.sent();

        let end = Duration::from_secs(3);
        let last = control.encode(&sender, end, end, true).unwrap();
        assert_eq!(&last[16..20], &270_042_u32.to_be_bytes());
        assert_eq!(&last[20..28], &[0, 0, 0, 2, 0, 0, 2, 52]);
        assert_eq!(&last[38..54], b"abcdefghijklmnop");
        assert_eq!(&last[56..], &[0x81, 203, 0, 1, 0, 0, 0, 7]);
    }
}
