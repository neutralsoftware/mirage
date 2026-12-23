//! Packets of GDB's remote protocol: `$text#checksum`.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use crate::Result;

const ESCAPE: u8 = b'}';

/// How long to wait for the answer to a question.
const PATIENCE: Duration = Duration::from_secs(10);

pub struct Wire {
    stream: TcpStream,
    pending: Vec<u8>,
    /// Both sides confirm every packet until they agree not to.
    pub acknowledges: bool,
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, b| sum.wrapping_add(*b))
}

pub fn encode(payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 4);
    for &byte in payload {
        match byte {
            b'$' | b'#' | b'*' | ESCAPE => body.extend([ESCAPE, byte ^ 0x20]),
            _ => body.push(byte),
        }
    }
    let sum = checksum(&body);
    let mut out = vec![b'$'];
    out.extend(body);
    out.extend(format!("#{sum:02x}").bytes());
    out
}

/// Undoes escapes and run lengths.
fn decode(body: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(body.len());
    let mut bytes = body.iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            ESCAPE => out.extend(bytes.next().map(|b| b ^ 0x20)),
            b'*' => {
                let count = bytes.next().unwrap_or(29).saturating_sub(29) as usize;
                if let Some(&last) = out.last() {
                    out.extend(std::iter::repeat_n(last, count));
                }
            }
            _ => out.push(byte),
        }
    }
    out
}

/// Takes one packet from the front of `pending`. Everything before it is dropped.
fn take(pending: &mut Vec<u8>) -> Option<(Vec<u8>, bool)> {
    let start = pending.iter().position(|b| matches!(b, b'$' | b'%'))?;
    let hash = start + pending[start..].iter().position(|&b| b == b'#')?;
    let sum = pending.get(hash + 1..hash + 3)?;
    let sum = std::str::from_utf8(sum).ok();
    let body = &pending[start + 1..hash];
    let is_right = sum.and_then(|s| u8::from_str_radix(s, 16).ok()) == Some(checksum(body));
    let is_notice = pending[start] == b'%';
    let packet = decode(body);
    pending.drain(..hash + 3);
    if is_notice {
        return take(pending);
    }
    Some((packet, is_right))
}

impl Wire {
    pub fn new(stream: TcpStream) -> Self {
        let _ = stream.set_nodelay(true);
        Self {
            stream,
            pending: Vec::new(),
            acknowledges: true,
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.stream
            .write_all(bytes)
            .map_err(|err| format!("The connection to the debug server is lost: {err}"))
    }

    pub fn send(&mut self, payload: &[u8]) -> Result<()> {
        self.write(&encode(payload))
    }

    /// Stops a running program. This is not a packet.
    pub fn interrupt(&mut self) -> Result<()> {
        self.write(&[3])
    }

    /// The next packet, or `None` when none arrives in time.
    pub fn receive(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>> {
        let start = Instant::now();
        let mut chunk = [0; 16 << 10];
        loop {
            if let Some((packet, is_right)) = take(&mut self.pending) {
                if self.acknowledges {
                    self.write(if is_right { b"+" } else { b"-" })?;
                    if !is_right {
                        continue;
                    }
                }
                return Ok(Some(packet));
            }
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Ok(None);
            }
            let _ = self.stream.set_read_timeout(Some(left));
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("The debug server has closed the connection".into()),
                Ok(len) => self.pending.extend(&chunk[..len]),
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(err) => {
                    return Err(format!("The connection to the debug server is lost: {err}"));
                }
            }
        }
    }

    /// Sends a question and waits for its answer.
    pub fn ask(&mut self, question: &str) -> Result<Vec<u8>> {
        self.send(question.as_bytes())?;
        self.receive(PATIENCE)?
            .ok_or_else(|| "The debug server does not answer".into())
    }

    pub fn ask_text(&mut self, question: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.ask(question)?).into_owned())
    }

    /// Reads a document in as many pieces as it takes. `None` when the server does not have it.
    pub fn transfer(&mut self, object: &str, annex: &str) -> Result<Option<Vec<u8>>> {
        let mut out = Vec::new();
        loop {
            let question = format!("qXfer:{object}:read:{annex}:{:x},{:x}", out.len(), 0xff0);
            let part = self.ask(&question)?;
            match part.first() {
                Some(b'l') => {
                    out.extend(&part[1..]);
                    return Ok(Some(out));
                }
                Some(b'm') if part.len() > 1 => out.extend(&part[1..]),
                _ => return Ok(None),
            }
        }
    }
}

pub fn from_hex(text: &str) -> Vec<u8> {
    let digit = |b: u8| (b as char).to_digit(16);
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map_while(|pair| Some((digit(pair[0])? << 4 | digit(pair[1])?) as u8))
        .collect()
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_survive_the_trip() {
        assert_eq!(encode(b"OK"), b"$OK#9a");
        let payload = b"a$b#c}d*e";
        let mut wire = b"++".to_vec();
        wire.extend(encode(payload));
        wire.extend(b"%Stop:T05#00$0* #7");
        assert_eq!(take(&mut wire), Some((payload.to_vec(), true)));
        assert_eq!(take(&mut wire), None);
        wire.push(b'a');
        // `0* ` stands for four zeros, and notices are skipped.
        assert_eq!(take(&mut wire), Some((b"0000".to_vec(), true)));
        assert_eq!(from_hex("01ff"), [1, 0xff]);
    }
}
