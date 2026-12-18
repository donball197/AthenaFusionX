use ring::hmac::{self, HMAC_SHA256};
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_ADDRESS: &str = "127.0.0.1:39475";
pub const DEFAULT_SECRET_PATH: &str = "/data/data/com.termux/files/home/.afx_secret";
pub const MAGIC: [u8; 4] = *b"AFX1";
pub const PROTOCOL_VERSION: u16 = 1;
pub const ANDROID_PLATFORM_ID: u64 = 0x414E4452;
pub const CAPABILITY_VALUE: u64 = 42;
const FRAME_SIZE: usize = 32;
const CHALLENGE_SIZE: usize = 16;

#[derive(Debug)]
pub enum BridgeError {
    Io(io::Error),
    InvalidSecretFormat,
    InvalidSecretHex,
    Protocol(&'static str),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "bridge I/O error: {e}"),
            Self::InvalidSecretFormat => {
                write!(f, "pairing-secret file must contain 64 hex characters")
            }
            Self::InvalidSecretHex => write!(f, "pairing-secret file contains invalid hexadecimal"),
            Self::Protocol(message) => write!(f, "bridge protocol error: {message}"),
        }
    }
}

impl Error for BridgeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for BridgeError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub address: SocketAddr,
    pub secret_path: PathBuf,
    pub timeout: Duration,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            address: DEFAULT_ADDRESS.parse().expect("valid default socket address"),
            secret_path: PathBuf::from(DEFAULT_SECRET_PATH),
            timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub value: u64,
    pub platform_id: u64,
}

pub struct BridgeClient {
    stream: TcpStream,
    next_request_id: u64,
}

impl BridgeClient {
    /// Connects to the Android listener and completes its HMAC-SHA256 challenge.
    /// A successful return means the TCP connection and challenge exchange worked.
    /// Call ping() to verify the authenticated protocol is responding.
    pub fn connect(config: &BridgeConfig) -> Result<Self, BridgeError> {
        let mut secret = load_secret(&config.secret_path)?;

        let result = (|| {
            let mut stream = TcpStream::connect_timeout(&config.address, config.timeout)?;
            stream.set_read_timeout(Some(config.timeout))?;
            stream.set_write_timeout(Some(config.timeout))?;
            stream.set_nodelay(true)?;

            let mut nonce = [0u8; CHALLENGE_SIZE];
            stream.read_exact(&mut nonce)?;

            let key = hmac::Key::new(HMAC_SHA256, &secret);
            let tag = hmac::sign(&key, &nonce);
            stream.write_all(tag.as_ref())?;
            stream.flush()?;

            Ok(Self { stream, next_request_id: 1 })
        })();

        secret.fill(0);
        result
    }

    /// Sends PING and validates the complete response.
    pub fn ping(&mut self) -> Result<(), BridgeError> {
        let id = self.allocate_request_id()?;
        let (a, b) = self.request(1, 0x8001, id)?;

        if a != id || b != 0 {
            return Err(BridgeError::Protocol("PING payload mismatch"));
        }

        Ok(())
    }

    /// Queries the Android listener's advertised capability and platform ID.
    pub fn capabilities(&mut self) -> Result<Capabilities, BridgeError> {
        let id = self.allocate_request_id()?;
        let (value, platform_id) = self.request(2, 0x8002, id)?;

        if value != CAPABILITY_VALUE || platform_id != ANDROID_PLATFORM_ID {
            return Err(BridgeError::Protocol("CAPS payload mismatch"));
        }

        Ok(Capabilities { value, platform_id })
    }

    fn allocate_request_id(&mut self) -> Result<u64, BridgeError> {
        let id = self.next_request_id;
        self.next_request_id = self
            .next_request_id
            .checked_add(1)
            .ok_or(BridgeError::Protocol("request ID exhausted"))?;
        Ok(id)
    }

    fn request(
        &mut self,
        opcode: u16,
        expected_response_opcode: u16,
        request_id: u64,
    ) -> Result<(u64, u64), BridgeError> {
        let frame = make_frame(opcode, request_id);
        self.stream.write_all(&frame)?;
        self.stream.flush()?;

        let mut response = [0u8; FRAME_SIZE];
        self.stream.read_exact(&mut response)?;
        decode_response(&response, expected_response_opcode, request_id)
    }
}

fn load_secret(path: &PathBuf) -> Result<Vec<u8>, BridgeError> {
    let text = fs::read_to_string(path)?;
    decode_secret(text.trim())
}

fn decode_secret(text: &str) -> Result<Vec<u8>, BridgeError> {
    if text.len() != 64 || !text.is_ascii() {
        return Err(BridgeError::InvalidSecretFormat);
    }

    let mut secret = Vec::with_capacity(32);

    for i in (0..64).step_by(2) {
        match u8::from_str_radix(&text[i..i + 2], 16) {
            Ok(byte) => secret.push(byte),
            Err(_) => {
                secret.fill(0);
                return Err(BridgeError::InvalidSecretHex);
            }
        }
    }

    Ok(secret)
}

fn make_frame(opcode: u16, request_id: u64) -> [u8; FRAME_SIZE] {
    let mut frame = [0u8; FRAME_SIZE];
    frame[0..4].copy_from_slice(&MAGIC);
    frame[4..6].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    frame[6..8].copy_from_slice(&opcode.to_be_bytes());
    frame[8..16].copy_from_slice(&request_id.to_be_bytes());
    frame
}

fn decode_response(
    frame: &[u8; FRAME_SIZE],
    expected_opcode: u16,
    expected_id: u64,
) -> Result<(u64, u64), BridgeError> {
    if frame[0..4] != MAGIC {
        return Err(BridgeError::Protocol("response magic mismatch"));
    }

    let version = u16::from_be_bytes([frame[4], frame[5]]);
    let opcode = u16::from_be_bytes([frame[6], frame[7]]);
    let request_id = u64::from_be_bytes(frame[8..16].try_into().unwrap());
    let a = u64::from_be_bytes(frame[16..24].try_into().unwrap());
    let b = u64::from_be_bytes(frame[24..32].try_into().unwrap());

    if version != PROTOCOL_VERSION {
        return Err(BridgeError::Protocol("response version mismatch"));
    }
    if opcode != expected_opcode {
        return Err(BridgeError::Protocol("response opcode mismatch"));
    }
    if request_id != expected_id {
        return Err(BridgeError::Protocol("response request ID mismatch"));
    }

    Ok((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_encoding_is_big_endian_and_32_bytes() {
        let frame = make_frame(2, 0x0102030405060708);
        assert_eq!(frame.len(), 32);
        assert_eq!(&frame[0..4], b"AFX1");
        assert_eq!(&frame[4..6], &[0, 1]);
        assert_eq!(&frame[6..8], &[0, 2]);
        assert_eq!(&frame[8..16], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(&frame[16..32], &[0; 16]);
    }

    #[test]
    fn valid_ping_response_decodes() {
        let mut frame = make_frame(0x8001, 1001);
        frame[16..24].copy_from_slice(&1001u64.to_be_bytes());
        assert_eq!(decode_response(&frame, 0x8001, 1001).unwrap(), (1001, 0));
    }

    #[test]
    fn valid_caps_response_decodes() {
        let mut frame = make_frame(0x8002, 1002);
        frame[16..24].copy_from_slice(&CAPABILITY_VALUE.to_be_bytes());
        frame[24..32].copy_from_slice(&ANDROID_PLATFORM_ID.to_be_bytes());

        assert_eq!(
            decode_response(&frame, 0x8002, 1002).unwrap(),
            (CAPABILITY_VALUE, ANDROID_PLATFORM_ID)
        );
    }

    #[test]
    fn rejects_bad_magic() {
        let mut frame = make_frame(0x8001, 1);
        frame[0] = b'X';
        assert!(matches!(
            decode_response(&frame, 0x8001, 1),
            Err(BridgeError::Protocol("response magic mismatch"))
        ));
    }

    #[test]
    fn rejects_wrong_version() {
        let mut frame = make_frame(0x8001, 1);
        frame[5] = 2;
        assert!(matches!(
            decode_response(&frame, 0x8001, 1),
            Err(BridgeError::Protocol("response version mismatch"))
        ));
    }

    #[test]
    fn rejects_wrong_opcode() {
        let frame = make_frame(0xFFFF, 1);
        assert!(matches!(
            decode_response(&frame, 0x8001, 1),
            Err(BridgeError::Protocol("response opcode mismatch"))
        ));
    }

    #[test]
    fn rejects_wrong_request_id() {
        let frame = make_frame(0x8001, 2);
        assert!(matches!(
            decode_response(&frame, 0x8001, 1),
            Err(BridgeError::Protocol("response request ID mismatch"))
        ));
    }

    #[test]
    fn pairing_secret_parser_accepts_32_bytes() {
        let text = "ab".repeat(32);
        let decoded = decode_secret(&text).unwrap();

        assert_eq!(decoded.len(), 32);
        assert!(decoded.iter().all(|byte| *byte == 0xab));
    }

    #[test]
    fn pairing_secret_parser_rejects_incorrect_length() {
        assert!(matches!(decode_secret("abc"), Err(BridgeError::InvalidSecretFormat)));
    }

    #[test]
    fn pairing_secret_parser_rejects_non_ascii() {
        let text = "é".repeat(32);

        assert!(matches!(decode_secret(&text), Err(BridgeError::InvalidSecretFormat)));
    }

    #[test]
    fn pairing_secret_parser_rejects_invalid_hex() {
        let text = "gg".repeat(32);

        assert!(matches!(decode_secret(&text), Err(BridgeError::InvalidSecretHex)));
    }
}
