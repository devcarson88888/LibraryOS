//! SSH-2.0 client for the live UEFI shell.
//!
//! Implements version exchange, curve25519-sha256 key exchange with
//! ssh-ed25519 host keys, chacha20-poly1305@openssh.com packet encryption,
//! password authentication, and an interactive shell channel whose output
//! is rendered through a small ANSI-stripping terminal emulator.

use crate::arch::x86_64;
use crate::console;
use crate::crypto::{base64_encode, chacha20_xor, ed25519_verify, poly1305_mac, x25519};
use crate::keyboard::{self, KeyEvent};
use crate::net::{dhcp_acquire, resolve_host, TcpStream};
use crate::rtc;
use crate::sha256;
use crate::uefi::{boot_services, MemoryType, SimpleTextInputProtocol, EFI_SUCCESS};
use core::ffi::c_void;
use core::ptr::NonNull;

const SSH_VERSION_LINE: &[u8] = b"SSH-2.0-LibraryOS_1.0";
const SSH_VERSION_WIRE: &[u8] = b"SSH-2.0-LibraryOS_1.0\r\n";

const MSG_DISCONNECT: u8 = 1;
const MSG_IGNORE: u8 = 2;
const MSG_UNIMPLEMENTED: u8 = 3;
const MSG_DEBUG: u8 = 4;
const MSG_SERVICE_REQUEST: u8 = 5;
const MSG_SERVICE_ACCEPT: u8 = 6;
const MSG_EXT_INFO: u8 = 7;
const MSG_KEXINIT: u8 = 20;
const MSG_NEWKEYS: u8 = 21;
const MSG_KEXDH_INIT: u8 = 30;
const MSG_KEXDH_REPLY: u8 = 31;
const MSG_USERAUTH_REQUEST: u8 = 50;
const MSG_USERAUTH_FAILURE: u8 = 51;
const MSG_USERAUTH_SUCCESS: u8 = 52;
const MSG_GLOBAL_REQUEST: u8 = 80;
const MSG_REQUEST_FAILURE: u8 = 82;
const MSG_CHANNEL_OPEN: u8 = 90;
const MSG_CHANNEL_OPEN_CONFIRMATION: u8 = 91;
const MSG_CHANNEL_OPEN_FAILURE: u8 = 92;
const MSG_WINDOW_ADJUST: u8 = 93;
const MSG_CHANNEL_DATA: u8 = 94;
const MSG_CHANNEL_EXTENDED_DATA: u8 = 95;
const MSG_CHANNEL_EOF: u8 = 96;
const MSG_CHANNEL_CLOSE: u8 = 97;
const MSG_CHANNEL_REQUEST: u8 = 98;
const MSG_CHANNEL_SUCCESS: u8 = 99;
const MSG_CHANNEL_FAILURE: u8 = 100;

/// Largest wire packet we accept; server packets stay well below this.
const MAX_PACKET: usize = 35_000;
/// Inline capacity for payload builders (all outbound packets are small).
const BUILDER_CAP: usize = 2048;
/// Largest single payload handed to send_packet.
const SEND_PAYLOAD_LIMIT: usize = 1024;
const LOCAL_CHANNEL: u32 = 0;
const LOCAL_WINDOW: u32 = 2_097_152;
const LOCAL_MAX_PACKET: u32 = 32_768;

const KEX_ALGORITHMS: &[&[u8]] = &[b"curve25519-sha256", b"curve25519-sha256@libssh.org"];
const HOST_KEY_ALGORITHMS: &[&[u8]] = &[b"ssh-ed25519"];
const CIPHER_ALGORITHMS: &[&[u8]] = &[b"chacha20-poly1305@openssh.com"];

/// Fill `buffer` from the best available entropy: RTC clock, TSC timing,
/// and address entropy, folded through SHA-256.
fn fill_random(buffer: &mut [u8]) {
    let mut seed = [0u8; 32];
    if let Some(time) = rtc::read() {
        seed[0..2].copy_from_slice(&time.year.to_le_bytes());
        seed[2] = time.month;
        seed[3] = time.day;
        seed[4] = time.hour;
        seed[5] = time.minute;
        seed[6] = time.second;
    }
    let address = fill_random as *const () as usize;
    seed[8..16].copy_from_slice(&(address as u64).to_le_bytes());
    let mut offset = 0usize;
    let mut counter = 0u64;
    while offset < buffer.len() {
        counter += 1;
        let spin = (x86_64::cycle_counter() >> 6) & 0x3ff;
        for _ in 0..=spin {
            unsafe { x86_64::pause() };
        }
        let mut block = seed;
        let tail = [
            x86_64::cycle_counter() as u8,
            counter as u8,
            (counter >> 8) as u8,
            (counter >> 16) as u8,
        ];
        block[16..20].copy_from_slice(&tail);
        seed = sha256::digest(&block);
        let take = core::cmp::min(32, buffer.len() - offset);
        buffer[offset..offset + take].copy_from_slice(&seed[..take]);
        offset += take;
    }
}

fn be32(bytes: &[u8]) -> usize {
    ((bytes[0] as usize) << 24)
        | ((bytes[1] as usize) << 16)
        | ((bytes[2] as usize) << 8)
        | (bytes[3] as usize)
}

/// Fixed-capacity byte builder for payload assembly. All writes saturate
/// at the inline capacity; every caller stays well below it.
struct Vec8 {
    buffer: [u8; BUILDER_CAP],
    len: usize,
}

impl Vec8 {
    fn new() -> Self {
        Self {
            buffer: [0; BUILDER_CAP],
            len: 0,
        }
    }

    fn push(&mut self, byte: u8) {
        if self.len < BUILDER_CAP {
            self.buffer[self.len] = byte;
            self.len += 1;
        }
    }

    fn extend(&mut self, data: &[u8]) {
        let take = core::cmp::min(data.len(), BUILDER_CAP - self.len);
        self.buffer[self.len..self.len + take].copy_from_slice(&data[..take]);
        self.len += take;
    }

    fn u32(&mut self, value: u32) {
        let offset = self.len;
        self.buffer[offset] = (value >> 24) as u8;
        self.buffer[offset + 1] = (value >> 16) as u8;
        self.buffer[offset + 2] = (value >> 8) as u8;
        self.buffer[offset + 3] = value as u8;
        self.len += 4;
    }

    fn u8(&mut self, value: u8) {
        self.push(value);
    }

    fn boolean(&mut self, value: bool) {
        self.push(value as u8);
    }

    fn string(&mut self, data: &[u8]) {
        self.u32(data.len() as u32);
        self.extend(data);
    }

    fn bytes(&self) -> &[u8] {
        &self.buffer[..self.len]
    }
}

/// Non-cryptographic byte reader over a received payload.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn u8(&mut self) -> Result<u8, &'static str> {
        if self.pos >= self.data.len() {
            return Err("truncated packet");
        }
        let value = self.data[self.pos];
        self.pos += 1;
        Ok(value)
    }

    fn u32(&mut self) -> Result<u32, &'static str> {
        if self.pos + 4 > self.data.len() {
            return Err("truncated packet");
        }
        let value = be32(&self.data[self.pos..self.pos + 4]) as u32;
        self.pos += 4;
        Ok(value)
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], &'static str> {
        if self.pos + length > self.data.len() {
            return Err("truncated packet");
        }
        let slice = &self.data[self.pos..self.pos + length];
        self.pos += length;
        Ok(slice)
    }

    fn string(&mut self) -> Result<&'a [u8], &'static str> {
        let length = self.u32()? as usize;
        if self.pos + length > self.data.len() {
            return Err("truncated packet");
        }
        let slice = &self.data[self.pos..self.pos + length];
        self.pos += length;
        Ok(slice)
    }
}

/// One direction's chacha20-poly1305@openssh.com keys: the main stream
/// encrypts payloads and builds the Poly1305 key, the header stream
/// encrypts the packet length.
struct Cipher {
    main_key: [u8; 32],
    header_key: [u8; 32],
}

impl Cipher {
    fn nonce(sequence: u32) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[4..12].copy_from_slice(&u64::from(sequence).to_be_bytes());
        nonce
    }
}

/// Large wire buffer allocated from UEFI pool memory so the SSH session
/// keeps hundreds of kilobytes off the (small) firmware stack.
struct WireBuf {
    data: *mut u8,
    capacity: usize,
    len: usize,
}

impl WireBuf {
    fn new(capacity: usize) -> Result<Self, &'static str> {
        unsafe {
            let Some(boot_services) = boot_services() else {
                return Err("boot services unavailable");
            };
            let mut raw: *mut c_void = core::ptr::null_mut();
            if (boot_services.allocate_pool())(MemoryType::BootServicesData, capacity, &mut raw)
                != EFI_SUCCESS
                || raw.is_null()
            {
                return Err("cannot allocate session buffers");
            }
            Ok(Self {
                data: raw.cast::<u8>(),
                capacity,
                len: 0,
            })
        }
    }

    fn reset(&mut self) {
        self.len = 0;
    }

    fn len(&self) -> usize {
        self.len
    }

    fn extend(&mut self, data: &[u8]) -> Result<(), &'static str> {
        if data.len() > self.capacity - self.len {
            return Err("wire buffer full");
        }
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.data.add(self.len), data.len());
        }
        self.len += data.len();
        Ok(())
    }

    fn u32(&mut self, value: u32) -> Result<(), &'static str> {
        self.extend(&value.to_be_bytes())
    }

    fn as_slice(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.data, self.len) }
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.data, self.len) }
    }

    /// Move the packet payload to the front and shift trailing bytes in
    /// behind it, consuming one wire packet from the buffer.
    fn skip_front(&mut self, count: usize) {
        let old_len = self.len;
        let data = self.as_mut_slice();
        data.copy_within(count..old_len, 0);
        self.len = old_len - count;
    }

    /// Move one packet's payload to the front, with any trailing bytes
    /// behind it; the payload must be skipped before the next parse.
    fn drain_packet(&mut self, total: usize, payload_start: usize, payload_end: usize) -> usize {
        let payload_len = payload_end - payload_start;
        let old_len = self.len;
        let data = self.as_mut_slice();
        data.copy_within(payload_start..payload_end, 0);
        data.copy_within(total..old_len, payload_len);
        self.len = payload_len + (old_len - total);
        payload_len
    }
}

impl Drop for WireBuf {
    fn drop(&mut self) {
        unsafe {
            if let Some(boot_services) = boot_services() {
                (boot_services.free_pool())(self.data.cast::<c_void>());
            }
        }
    }
}

struct Session {
    stream: TcpStream,
    send_wire: WireBuf,
    recv_wire: WireBuf,
    recv_payload: usize,
    c2s: Option<Cipher>,
    s2c: Option<Cipher>,
    send_sequence: u32,
    recv_sequence: u32,
}

impl Session {
    fn new(stream: TcpStream) -> Result<Self, &'static str> {
        Ok(Self {
            stream,
            send_wire: WireBuf::new(MAX_PACKET + 64)?,
            recv_wire: WireBuf::new(MAX_PACKET + 64)?,
            recv_payload: 0,
            c2s: None,
            s2c: None,
            send_sequence: 0,
            recv_sequence: 0,
        })
    }

    /// Send one packet with `payload` (without length/padding framing).
    fn send_packet(&mut self, payload: &[u8]) -> Result<(), &'static str> {
        if payload.len() > SEND_PAYLOAD_LIMIT {
            return Err("packet payload too large");
        }
        let remainder = (1 + payload.len() + 4) % 8;
        let padding = 4 + (8 - remainder) % 8;
        let packet_len = 1 + payload.len() + padding;
        let mut plain = [0u8; SEND_PAYLOAD_LIMIT + 64];
        plain[0] = padding as u8;
        plain[1..1 + payload.len()].copy_from_slice(payload);
        let sequence = self.send_sequence;
        self.send_wire.reset();
        match &self.c2s {
            Some(cipher) => {
                let mut poly_key = [0u8; 32];
                chacha20_xor(&cipher.main_key, 0, &Cipher::nonce(sequence), &mut poly_key);
                let mut header_stream = [0u8; 4];
                chacha20_xor(
                    &cipher.header_key,
                    0,
                    &Cipher::nonce(sequence),
                    &mut header_stream,
                );
                let mut header = (packet_len as u32).to_be_bytes();
                for index in 0..4 {
                    header[index] ^= header_stream[index];
                }
                self.send_wire.extend(&header)?;
                let start = self.send_wire.len();
                self.send_wire.extend(&plain[..packet_len])?;
                let wire = self.send_wire.as_mut_slice();
                chacha20_xor(
                    &cipher.main_key,
                    1,
                    &Cipher::nonce(sequence),
                    &mut wire[start..start + packet_len],
                );
                let tag = poly1305_mac(
                    &poly_key,
                    &header,
                    &self.send_wire.as_slice()[start..start + packet_len],
                );
                self.send_wire.extend(&tag)?;
            }
            None => {
                self.send_wire.u32(packet_len as u32)?;
                self.send_wire.extend(&plain[..packet_len])?;
            }
        }
        self.send_sequence = self.send_sequence.wrapping_add(1);
        self.stream.send(self.send_wire.as_slice())
    }

    /// Append wire bytes from the TCP stream into the receive buffer.
    fn fill(&mut self, timeout_ms: u64) -> Result<usize, &'static str> {
        let mut scratch = [0u8; 4096];
        let received = self.stream.receive(&mut scratch, timeout_ms)?;
        if received > 0 {
            let space = self.recv_wire.capacity - self.recv_wire.len;
            let take = core::cmp::min(received, space);
            self.recv_wire.extend(&scratch[..take])?;
        }
        Ok(received)
    }

    /// Extract the next complete packet payload, if one is buffered. The
    /// returned slice points into the receive buffer and stays valid until
    /// the session is used again.
    fn next_packet(&mut self) -> Result<Option<&[u8]>, &'static str> {
        if self.recv_payload != 0 {
            let pending = self.recv_payload;
            self.recv_payload = 0;
            self.recv_wire.skip_front(pending);
        }
        if self.recv_wire.len() < 4 {
            return Ok(None);
        }
        if let Some(cipher) = self.s2c.as_ref() {
            let mut poly_key = [0u8; 32];
            chacha20_xor(
                &cipher.main_key,
                0,
                &Cipher::nonce(self.recv_sequence),
                &mut poly_key,
            );
            let mut header_stream = [0u8; 4];
            chacha20_xor(
                &cipher.header_key,
                0,
                &Cipher::nonce(self.recv_sequence),
                &mut header_stream,
            );
            let mut encrypted_header = [0u8; 4];
            encrypted_header.copy_from_slice(&self.recv_wire.as_slice()[..4]);
            let mut header = encrypted_header;
            for index in 0..4 {
                header[index] ^= header_stream[index];
            }
            let length = u32::from_be_bytes(header) as usize;
            if !(4..=MAX_PACKET).contains(&length) {
                return Err("bad packet length");
            }
            let total = 4 + length + 16;
            if self.recv_wire.len() < total {
                return Ok(None);
            }
            let ciphertext = &self.recv_wire.as_slice()[4..4 + length];
            let tag = &self.recv_wire.as_slice()[4 + length..total];
            let expected = poly1305_mac(&poly_key, &encrypted_header, ciphertext);
            let mut difference = 0u8;
            for index in 0..16 {
                difference |= expected[index] ^ tag[index];
            }
            if difference != 0 {
                return Err("packet authentication failed");
            }
            let wire = self.recv_wire.as_mut_slice();
            chacha20_xor(
                &cipher.main_key,
                1,
                &Cipher::nonce(self.recv_sequence),
                &mut wire[4..4 + length],
            );
            self.recv_sequence = self.recv_sequence.wrapping_add(1);
            let padding = wire[4] as usize;
            if padding + 1 > length {
                return Err("bad padding");
            }
            let payload_end = 4 + length - padding;
            let payload_len = self.recv_wire.drain_packet(total, 5, payload_end);
            self.recv_payload = payload_len;
            return Ok(Some(&self.recv_wire.as_slice()[..payload_len]));
        }
        let mut header = [0u8; 4];
        header.copy_from_slice(&self.recv_wire.as_slice()[..4]);
        let length = u32::from_be_bytes(header) as usize;
        if !(4..=MAX_PACKET).contains(&length) {
            return Err("bad packet length");
        }
        let total = 4 + length;
        if self.recv_wire.len() < total {
            return Ok(None);
        }
        let padding = self.recv_wire.as_slice()[4] as usize;
        if padding + 1 > length {
            return Err("bad padding");
        }
        let payload_end = 4 + length - padding;
        self.recv_sequence = self.recv_sequence.wrapping_add(1);
        let payload_len = self.recv_wire.drain_packet(total, 5, payload_end);
        self.recv_payload = payload_len;
        Ok(Some(&self.recv_wire.as_slice()[..payload_len]))
    }
}

fn contains_name(list: &[u8], names: &[&[u8]]) -> bool {
    let mut start = 0usize;
    for index in 0..=list.len() {
        if index == list.len() || list[index] == b',' {
            if names.contains(&&list[start..index]) {
                return true;
            }
            start = index + 1;
        }
    }
    false
}

/// SHA-256 fingerprint of a public key blob, OpenSSH style (no padding).
fn fingerprint(public_key_blob: &[u8]) -> ([u8; 64], usize) {
    let digest = sha256::digest(public_key_blob);
    let mut text = [0u8; 64];
    let written = base64_encode(&digest, &mut text);
    let mut length = written;
    while length > 0 && text[length - 1] == b'=' {
        length -= 1;
    }
    (text, length)
}

fn encode_mpint(value: &[u8; 32]) -> Vec8 {
    let mut first = 0usize;
    while first < 32 && value[first] == 0 {
        first += 1;
    }
    let mut out = Vec8::new();
    if first == 32 {
        out.u32(1);
        out.u8(0);
        return out;
    }
    let needs_pad = value[first] & 0x80 != 0;
    out.u32((32 - first + needs_pad as usize) as u32);
    if needs_pad {
        out.u8(0);
    }
    out.extend(&value[first..]);
    out
}

fn sha256_parts(parts: &[&[u8]], scratch: &mut Vec8) -> Result<[u8; 32], &'static str> {
    scratch.len = 0;
    for part in parts {
        if scratch.len + part.len() > scratch.buffer.len() {
            return Err("exchange hash too large");
        }
        scratch.extend(part);
    }
    let mut copy = Vec8::new();
    copy.extend(scratch.bytes());
    Ok(sha256::digest(copy.bytes()))
}

fn receive_packet(session: &mut Session) -> Result<&[u8], &'static str> {
    loop {
        if let Some(packet) = session.next_packet()? {
            if packet.is_empty() {
                continue;
            }
            return Ok(packet);
        }
        session.fill(10_000)?;
    }
}

fn parse_host_key(blob: &[u8]) -> Result<&[u8], &'static str> {
    let mut reader = Reader::new(blob);
    let name = reader.string()?;
    if name != b"ssh-ed25519" {
        return Err("unsupported host key type");
    }
    reader.string()
}

fn parse_signature(blob: &[u8]) -> Result<[u8; 64], &'static str> {
    let mut reader = Reader::new(blob);
    let name = reader.string()?;
    if name != b"ssh-ed25519" {
        return Err("unsupported signature type");
    }
    let signature = reader.string()?;
    if signature.len() != 64 {
        return Err("malformed signature");
    }
    let mut copy = [0u8; 64];
    copy.copy_from_slice(signature);
    Ok(copy)
}

fn derive_key(
    shared: &[u8; 32],
    exchange_hash: &[u8; 32],
    letter: u8,
    session_id: &[u8; 32],
) -> Result<[u8; 32], &'static str> {
    let k_mpint = encode_mpint(shared);
    let mut scratch = Vec8::new();
    sha256_parts(
        &[k_mpint.bytes(), exchange_hash, &[letter], session_id],
        &mut scratch,
    )
}

/// Derive one direction's 64-byte chacha20-poly1305@openssh.com key:
/// the first 32 bytes key the payload stream, the second 32 (RFC 4253
/// key extension `HASH(K || H || K1)`) key the length stream.
fn derive_cipher(
    shared: &[u8; 32],
    exchange_hash: &[u8; 32],
    letter: u8,
    session_id: &[u8; 32],
) -> Result<Cipher, &'static str> {
    let main_key = derive_key(shared, exchange_hash, letter, session_id)?;
    let k_mpint = encode_mpint(shared);
    let mut scratch = Vec8::new();
    let header_key = sha256_parts(&[k_mpint.bytes(), exchange_hash, &main_key], &mut scratch)?;
    Ok(Cipher {
        main_key,
        header_key,
    })
}

/// Drive the version exchange, KEX, and NEWKEYS; returns the session id.
fn handshake(
    session: &mut Session,
    input: &mut Input,
    target: &[u8],
) -> Result<[u8; 32], &'static str> {
    session.stream.send(SSH_VERSION_WIRE)?;

    let mut server_version = Vec8::new();
    let mut line = [0u8; 260];
    let mut line_len = 0usize;
    'banner: while server_version.len == 0 {
        let mut scratch = [0u8; 256];
        let received = session.stream.receive(&mut scratch, 10_000)?;
        if received == 0 {
            return Err("no SSH banner from server");
        }
        let mut position = 0usize;
        while position < received {
            let byte = scratch[position];
            position += 1;
            if byte == b'\n' {
                if line_len >= 4 && &line[..4] == b"SSH-" {
                    if line[line_len - 1] == b'\r' {
                        line_len -= 1;
                    }
                    server_version.extend(&line[..line_len]);
                    session.recv_wire.extend(&scratch[position..received])?;
                    break 'banner;
                }
                line_len = 0;
                continue;
            }
            if line_len < line.len() - 1 {
                line[line_len] = byte;
                line_len += 1;
            }
        }
    }

    let mut client_kex = Vec8::new();
    client_kex.u8(MSG_KEXINIT);
    let mut random = [0u8; 16];
    fill_random(&mut random);
    client_kex.extend(&random);
    client_kex.string(b"curve25519-sha256,curve25519-sha256@libssh.org");
    client_kex.string(b"ssh-ed25519");
    client_kex.string(b"chacha20-poly1305@openssh.com");
    client_kex.string(b"chacha20-poly1305@openssh.com");
    client_kex.string(b"hmac-sha2-256-etm@openssh.com,hmac-sha2-256");
    client_kex.string(b"hmac-sha2-256-etm@openssh.com,hmac-sha2-256");
    client_kex.string(b"none");
    client_kex.string(b"none");
    client_kex.string(b"");
    client_kex.string(b"");
    client_kex.boolean(false);
    client_kex.u32(0);
    session.send_packet(client_kex.bytes())?;

    let mut server_kex = Vec8::new();
    loop {
        let packet = receive_packet(session)?;
        match packet[0] {
            MSG_KEXINIT => {
                server_kex.extend(packet);
                break;
            }
            MSG_DISCONNECT => return Err("server disconnected during key exchange"),
            _ => {}
        }
    }
    let mut reader = Reader::new(&server_kex.bytes()[1..]);
    let _cookie = reader.bytes(16)?;
    let server_kex_algorithms = reader.string()?;
    if !contains_name(server_kex_algorithms, KEX_ALGORITHMS) {
        return Err("server does not support curve25519-sha256");
    }
    let server_host_keys = reader.string()?;
    if !contains_name(server_host_keys, HOST_KEY_ALGORITHMS) {
        return Err("server does not support ssh-ed25519 host keys");
    }
    let _ = reader.string()?;
    let server_ciphers = reader.string()?;
    if !contains_name(server_ciphers, CIPHER_ALGORITHMS) {
        return Err("server does not support chacha20-poly1305@openssh.com");
    }

    let mut private = [0u8; 32];
    fill_random(&mut private);
    let mut base = [0u8; 32];
    base[0] = 9;
    let public = x25519(&private, &base);

    let mut init = Vec8::new();
    init.u8(MSG_KEXDH_INIT);
    init.string(&public);
    session.send_packet(init.bytes())?;

    let mut reply = Vec8::new();
    loop {
        let packet = receive_packet(session)?;
        match packet[0] {
            MSG_KEXDH_REPLY => {
                reply.extend(packet);
                break;
            }
            MSG_DISCONNECT => return Err("server disconnected during key exchange"),
            _ => {}
        }
    }
    let mut reader = Reader::new(&reply.bytes()[1..]);
    let host_key_blob = reader.string()?;
    let server_public_slice = parse_host_key(host_key_blob)?;
    if server_public_slice.len() != 32 {
        return Err("malformed host key");
    }
    let mut server_public = [0u8; 32];
    server_public.copy_from_slice(server_public_slice);
    let server_share_slice = reader.string()?;
    if server_share_slice.len() != 32 {
        return Err("malformed server share");
    }
    let mut server_share = [0u8; 32];
    server_share.copy_from_slice(server_share_slice);
    let signature = parse_signature(reader.string()?)?;

    let shared = x25519(&private, &server_share);
    if shared == [0u8; 32] {
        return Err("key exchange produced an all-zero secret");
    }
    let k_mpint = encode_mpint(&shared);
    let mut hash_input = Vec8::new();
    hash_input.string(SSH_VERSION_LINE);
    hash_input.string(server_version.bytes());
    hash_input.string(client_kex.bytes());
    hash_input.string(server_kex.bytes());
    hash_input.string(host_key_blob);
    hash_input.string(&public);
    hash_input.string(&server_share);
    hash_input.extend(k_mpint.bytes());
    let exchange_hash = sha256::digest(hash_input.bytes());

    if !ed25519_verify(&server_public, &exchange_hash, &signature) {
        return Err("host key signature verification failed");
    }

    let (fingerprint_text, fingerprint_len) = fingerprint(host_key_blob);
    console::write(b"ssh: host key fingerprint: SHA256:");
    console::write(&fingerprint_text[..fingerprint_len]);
    console::write(b"\r\nssh: accept host key for ");
    console::write(target);
    console::write(b"? (y/n) ");
    let answer = read_answer(input);
    console::write(b"\r\n");
    if answer != b'y' {
        return Err("host key rejected");
    }

    session.send_packet(&[MSG_NEWKEYS])?;
    let mut session_id = [0u8; 32];
    session_id.copy_from_slice(&exchange_hash);

    let c2s = derive_cipher(&shared, &exchange_hash, b'C', &session_id)?;
    let s2c = derive_cipher(&shared, &exchange_hash, b'D', &session_id)?;
    session.c2s = Some(c2s);
    loop {
        let packet = receive_packet(session)?;
        match packet[0] {
            MSG_NEWKEYS => {
                session.s2c = Some(s2c);
                break;
            }
            MSG_DISCONNECT => return Err("server disconnected during key exchange"),
            _ => {}
        }
    }
    Ok(session_id)
}

/// Terminal input plumbing shared by prompts and the interactive session.
struct Input {
    keyboard: keyboard::Keyboard,
    uefi: Option<NonNull<SimpleTextInputProtocol>>,
    queue: [u8; 16],
    queue_len: usize,
    escape: u8,
    csi: [u8; 8],
    csi_len: usize,
    tilde: bool,
    line_start: bool,
    quit: bool,
}

impl Input {
    fn new(uefi: Option<NonNull<SimpleTextInputProtocol>>) -> Self {
        let mut keyboard = keyboard::Keyboard::new();
        if uefi.is_none() {
            keyboard.init();
        }
        Self {
            keyboard,
            uefi,
            queue: [0; 16],
            queue_len: 0,
            escape: 0,
            csi: [0; 8],
            csi_len: 0,
            tilde: false,
            line_start: true,
            quit: false,
        }
    }

    fn pop(&mut self) -> Option<u8> {
        if self.queue_len == 0 {
            return None;
        }
        let byte = self.queue[0];
        self.queue.copy_within(1..self.queue_len, 0);
        self.queue_len -= 1;
        Some(byte)
    }

    fn push(&mut self, byte: u8) {
        if self.queue_len < self.queue.len() {
            self.queue[self.queue_len] = byte;
            self.queue_len += 1;
        }
    }

    /// Next raw byte to send to the remote side; None when idle.
    fn poll_byte(&mut self) -> Option<u8> {
        if let Some(byte) = self.pop() {
            return Some(byte);
        }
        if let Some(protocol) = self.uefi {
            if let Some(event) = self.keyboard.poll_event_uefi(protocol.as_ptr()) {
                if let Some(byte) = self.translate_event(event) {
                    return Some(byte);
                }
            }
        } else if let Some(event) = self.keyboard.poll_event() {
            if let Some(byte) = self.translate_event(event) {
                return Some(byte);
            }
        }
        self.serial_byte()
    }

    fn translate_event(&mut self, event: KeyEvent) -> Option<u8> {
        if let KeyEvent::Byte(byte) = event {
            let byte = if byte == 0x08 { 0x7f } else { byte };
            return self.plain(byte);
        }
        let mut staged: Option<u8> = None;
        let mut sink = |byte: u8| {
            if staged.is_none() {
                staged = Some(byte);
            } else {
                self.push(byte);
            }
        };
        Self::event_bytes(event, &mut sink);
        staged
    }

    fn plain(&mut self, byte: u8) -> Option<u8> {
        if self.line_start && byte == b'~' {
            self.tilde = true;
            return None;
        }
        if self.tilde {
            self.tilde = false;
            if byte == b'.' {
                self.quit = true;
                return None;
            }
            self.push(byte);
            self.line_start = false;
            return Some(b'~');
        }
        self.line_start = byte == b'\n' || byte == b'\r';
        Some(byte)
    }

    fn serial_byte(&mut self) -> Option<u8> {
        let byte = console::serial_read_byte()?;
        match self.escape {
            0 => {
                if byte == 0x1b {
                    self.escape = 1;
                    return None;
                }
                self.plain(byte)
            }
            1 => {
                if byte == b'[' {
                    self.escape = 2;
                    self.csi_len = 0;
                    return None;
                }
                self.escape = 0;
                self.push(byte);
                Some(0x1b)
            }
            _ => {
                let final_byte = (0x40..=0x7e).contains(&byte) && byte != b'[';
                if self.csi_len < self.csi.len() {
                    self.csi[self.csi_len] = byte;
                    self.csi_len += 1;
                }
                if !final_byte {
                    return None;
                }
                self.escape = 0;
                self.push(0x1b);
                self.push(b'[');
                for index in 0..self.csi_len {
                    self.push(self.csi[index]);
                }
                self.csi_len = 0;
                self.pop()
            }
        }
    }

    fn event_bytes(event: KeyEvent, sink: &mut dyn FnMut(u8)) {
        match event {
            KeyEvent::Byte(byte) => sink(byte),
            KeyEvent::Up => csi(sink, b'A'),
            KeyEvent::Down => csi(sink, b'B'),
            KeyEvent::Right => csi(sink, b'C'),
            KeyEvent::Left => csi(sink, b'D'),
            KeyEvent::Home => csi(sink, b'H'),
            KeyEvent::End => csi(sink, b'F'),
            KeyEvent::Delete => {
                sink(0x1b);
                sink(b'[');
                sink(b'3');
                sink(b'~');
            }
            KeyEvent::PageUp => {
                sink(0x1b);
                sink(b'[');
                sink(b'5');
                sink(b'~');
            }
            KeyEvent::PageDown => {
                sink(0x1b);
                sink(b'[');
                sink(b'6');
                sink(b'~');
            }
            KeyEvent::Escape => sink(0x1b),
        }
    }
}

fn csi(sink: &mut dyn FnMut(u8), final_byte: u8) {
    sink(0x1b);
    sink(b'[');
    sink(final_byte);
}

/// ANSI-aware output renderer: strips escape sequences, normalizes newlines.
struct Renderer {
    state: u8,
    pending_cr: bool,
}

impl Renderer {
    fn new() -> Self {
        Self {
            state: 0,
            pending_cr: false,
        }
    }

    fn emit(&mut self, data: &[u8]) {
        let mut out = Vec8::new();
        for &byte in data {
            if out.len >= BUILDER_CAP - 2 {
                console::write(out.bytes());
                out.len = 0;
            }
            match self.state {
                0 => match byte {
                    0x1b => self.state = 1,
                    b'\r' => self.pending_cr = true,
                    b'\n' => {
                        out.push(b'\n');
                        self.pending_cr = false;
                    }
                    _ => {
                        if self.pending_cr {
                            out.push(b'\n');
                            self.pending_cr = false;
                        }
                        if byte == b'\t' || byte >= 0x20 {
                            out.push(byte);
                        }
                    }
                },
                1 => {
                    self.state = if byte == b'[' {
                        2
                    } else if byte == b']' {
                        3
                    } else {
                        0
                    };
                }
                2 => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.state = 0;
                    }
                }
                3 => {
                    if byte == 0x07 {
                        self.state = 0;
                    } else if byte == 0x1b {
                        self.state = 4;
                    }
                }
                _ => {
                    self.state = if byte == b'\\' { 0 } else { 3 };
                }
            }
        }
        if self.pending_cr {
            out.push(b'\n');
            self.pending_cr = false;
        }
        if out.len > 0 {
            console::write(out.bytes());
        }
    }
}

/// Read a yes/no answer from console input.
fn read_answer(input: &mut Input) -> u8 {
    loop {
        if input.quit {
            return b'n';
        }
        if let Some(byte) = input.poll_byte() {
            match byte {
                b'y' | b'Y' => return b'y',
                b'n' | b'N' | 0x1b | 0x03 => return b'n',
                b'\r' | b'\n' => return b'n',
                _ => {}
            }
        }
        unsafe { x86_64::pause() };
    }
}

/// Read a line from console input; optionally echo typed characters.
fn read_line(input: &mut Input, echo: bool, buffer: &mut Vec8) {
    buffer.len = 0;
    loop {
        if input.quit {
            return;
        }
        if let Some(byte) = input.poll_byte() {
            match byte {
                b'\r' | b'\n' => {
                    if echo {
                        console::write(b"\r\n");
                    }
                    return;
                }
                0x7f | 0x08 => {
                    if buffer.len > 0 {
                        buffer.len -= 1;
                        if echo {
                            console::write(b"\x08 \x08");
                        }
                    }
                }
                0x03 => {
                    input.quit = true;
                    return;
                }
                _ => {
                    if buffer.len < 96 && (byte.is_ascii_graphic() || byte == b' ') {
                        buffer.push(byte);
                        if echo {
                            console::write(&[byte]);
                        }
                    }
                }
            }
        }
        unsafe { x86_64::pause() };
    }
}

/// Password authentication; returns nothing on success.
fn authenticate(
    session: &mut Session,
    input: &mut Input,
    user: Option<&[u8]>,
) -> Result<(), &'static str> {
    let mut request = Vec8::new();
    request.u8(MSG_SERVICE_REQUEST);
    request.string(b"ssh-userauth");
    session.send_packet(request.bytes())?;
    let mut accepted = false;
    while !accepted {
        let packet = receive_packet(session)?;
        match packet[0] {
            MSG_SERVICE_ACCEPT => accepted = true,
            MSG_DISCONNECT => return Err("server disconnected before authentication"),
            _ => {}
        }
    }

    let mut user_buffer = Vec8::new();
    let user = match user {
        Some(user) => user,
        None => loop {
            console::write(b"ssh: login: ");
            read_line(input, true, &mut user_buffer);
            if input.quit {
                return Err("cancelled");
            }
            if user_buffer.len > 0 {
                break user_buffer.bytes();
            }
            console::write(b"ssh: a login name is required\r\n");
        },
    };

    let mut authenticated = false;
    for attempt in 0..3 {
        console::write(b"ssh: password for ");
        console::write(user);
        console::write(b": ");
        let mut password = Vec8::new();
        read_line(input, false, &mut password);
        console::write(b"\r\n");
        if input.quit {
            return Err("cancelled");
        }
        let mut auth = Vec8::new();
        auth.u8(MSG_USERAUTH_REQUEST);
        auth.string(user);
        auth.string(b"ssh-connection");
        auth.string(b"password");
        auth.boolean(false);
        auth.string(password.bytes());
        session.send_packet(auth.bytes())?;
        let mut outcome: Option<bool> = None;
        while outcome.is_none() {
            let packet = receive_packet(session)?;
            match packet[0] {
                MSG_USERAUTH_SUCCESS => outcome = Some(true),
                MSG_USERAUTH_FAILURE => outcome = Some(false),
                MSG_DISCONNECT => return Err("server disconnected during authentication"),
                _ => {}
            }
        }
        if outcome == Some(true) {
            authenticated = true;
            break;
        }
        if attempt < 2 {
            console::write(b"ssh: permission denied, please try again.\r\n");
        }
    }
    if !authenticated {
        return Err("authentication failed");
    }
    Ok(())
}

/// Open a session channel, request a pty and shell, and relay I/O until
/// the channel closes, the user types `~.`, or an error occurs.
fn run_session(session: &mut Session, input: &mut Input) -> Result<(), &'static str> {
    let mut open = Vec8::new();
    open.u8(MSG_CHANNEL_OPEN);
    open.string(b"session");
    open.u32(LOCAL_CHANNEL);
    open.u32(LOCAL_WINDOW);
    open.u32(LOCAL_MAX_PACKET);
    session.send_packet(open.bytes())?;

    let mut server_channel = 0u32;
    let mut send_window = 0u32;
    let mut opened = false;
    while !opened {
        let packet = receive_packet(session)?;
        match packet[0] {
            MSG_CHANNEL_OPEN_CONFIRMATION => {
                let mut reader = Reader::new(&packet[1..]);
                let recipient = reader.u32()?;
                server_channel = reader.u32()?;
                send_window = reader.u32()?;
                let _ = reader.u32()?;
                if recipient != LOCAL_CHANNEL {
                    return Err("unexpected channel id");
                }
                opened = true;
            }
            MSG_CHANNEL_OPEN_FAILURE => return Err("server refused the session channel"),
            MSG_DISCONNECT => return Err("server disconnected while opening the channel"),
            _ => {}
        }
    }

    let mut pty = Vec8::new();
    pty.u8(MSG_CHANNEL_REQUEST);
    pty.u32(server_channel);
    pty.string(b"pty-req");
    pty.boolean(true);
    pty.string(b"xterm");
    pty.u32(80);
    pty.u32(24);
    pty.u32(0);
    pty.u32(0);
    pty.string(&[0]);
    session.send_packet(pty.bytes())?;

    let mut shell = Vec8::new();
    shell.u8(MSG_CHANNEL_REQUEST);
    shell.u32(server_channel);
    shell.string(b"shell");
    shell.boolean(true);
    session.send_packet(shell.bytes())?;

    let mut renderer = Renderer::new();
    let mut consumed = 0u32;
    let mut finished = false;
    let mut sent_close = false;
    while !finished {
        if input.quit {
            sent_close = true;
            break;
        }
        if let Some(byte) = input.poll_byte() {
            while send_window < 1 && !finished {
                let packet = receive_packet(session)?;
                let mut reader = Reader::new(&packet[1..]);
                match packet[0] {
                    MSG_WINDOW_ADJUST => {
                        let _ = reader.u32()?;
                        send_window = send_window.saturating_add(reader.u32()?);
                    }
                    MSG_CHANNEL_DATA | MSG_CHANNEL_EXTENDED_DATA => {
                        let _ = reader.u32()?;
                        if packet[0] == MSG_CHANNEL_EXTENDED_DATA {
                            let _ = reader.u32()?;
                        }
                        let data = reader.string()?;
                        renderer.emit(data);
                    }
                    MSG_CHANNEL_EOF | MSG_CHANNEL_CLOSE | MSG_DISCONNECT => finished = true,
                    _ => {}
                }
            }
            if finished {
                break;
            }
            let mut data = Vec8::new();
            data.u8(MSG_CHANNEL_DATA);
            data.u32(server_channel);
            data.string(&[byte]);
            session.send_packet(data.bytes())?;
            send_window = send_window.saturating_sub(1);
            continue;
        }
        let _ = session.fill(100)?;
        if session.stream.is_closed() {
            break;
        }
        let mut adjust = 0u32;
        let mut request_failure = false;
        while let Some(packet) = session.next_packet()? {
            match packet[0] {
                MSG_CHANNEL_DATA | MSG_CHANNEL_EXTENDED_DATA => {
                    let mut reader = Reader::new(&packet[1..]);
                    let _ = reader.u32()?;
                    if packet[0] == MSG_CHANNEL_EXTENDED_DATA {
                        let _ = reader.u32()?;
                    }
                    let data = reader.string()?;
                    renderer.emit(data);
                    consumed += data.len() as u32;
                    if consumed >= 131_072 {
                        adjust = consumed;
                        consumed = 0;
                    }
                }
                MSG_WINDOW_ADJUST => {
                    let mut reader = Reader::new(&packet[1..]);
                    let _ = reader.u32()?;
                    send_window = send_window.saturating_add(reader.u32()?);
                }
                MSG_CHANNEL_EOF | MSG_CHANNEL_CLOSE | MSG_DISCONNECT => {
                    finished = true;
                }
                MSG_CHANNEL_SUCCESS | MSG_CHANNEL_FAILURE => {}
                MSG_DEBUG | MSG_IGNORE | MSG_UNIMPLEMENTED | MSG_EXT_INFO => {}
                MSG_GLOBAL_REQUEST => {
                    let mut reader = Reader::new(&packet[1..]);
                    let _ = reader.string()?;
                    if reader.u8()? == 1 {
                        request_failure = true;
                    }
                }
                _ => {}
            }
        }
        if adjust > 0 {
            let mut message = Vec8::new();
            message.u8(MSG_WINDOW_ADJUST);
            message.u32(server_channel);
            message.u32(adjust);
            session.send_packet(message.bytes())?;
        }
        if request_failure {
            session.send_packet(&[MSG_REQUEST_FAILURE])?;
        }
        unsafe { x86_64::pause() };
    }
    if !sent_close {
        let mut close = Vec8::new();
        close.u8(MSG_CHANNEL_CLOSE);
        close.u32(server_channel);
        let _ = session.send_packet(close.bytes());
    }
    Ok(())
}

fn parse_port(bytes: &[u8]) -> Option<u16> {
    if bytes.is_empty() || bytes.len() > 5 {
        return None;
    }
    let mut value = 0u32;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + (byte - b'0') as u32;
    }
    if value == 0 || value > 65_535 {
        return None;
    }
    Some(value as u16)
}

/// Shell entry for `ssh [user@]host[:port]`.
pub fn ssh_command(arguments: &[u8], uefi_input: Option<NonNull<SimpleTextInputProtocol>>) -> i64 {
    if arguments == b"--help" {
        console::write(b"ssh: connect to a host with SSH-2.0\r\n");
        console::write(b"usage: ssh [user@]host[:port]\r\n");
        return 0;
    }
    if arguments.is_empty() {
        console::write(b"ssh: usage: ssh [user@]host[:port]\r\n");
        return 2;
    }
    if let Err(message) = dhcp_acquire() {
        console::write(b"ssh: ");
        console::write(message.as_bytes());
        console::write(b"\r\n");
        return 1;
    }

    let mut target = [0u8; 128];
    let target_len = core::cmp::min(arguments.len(), target.len());
    target[..target_len].copy_from_slice(&arguments[..target_len]);

    let mut user: Option<&[u8]> = None;
    let mut host_start = 0usize;
    for index in 0..target_len {
        if target[index] == b'@' {
            user = Some(&target[..index]);
            host_start = index + 1;
            break;
        }
    }
    let mut host_end = target_len;
    let mut port = 22u16;
    for index in host_start..target_len {
        if target[index] == b':' {
            if let Some(value) = parse_port(&target[index + 1..target_len]) {
                port = value;
                host_end = index;
            }
            break;
        }
    }
    let host = &target[host_start..host_end];
    if host.is_empty() {
        console::write(b"ssh: missing host\r\n");
        return 2;
    }

    console::write(b"ssh: resolving ");
    console::write(host);
    console::write(b"\r\n");
    let address = match resolve_host(host) {
        Ok(address) => address,
        Err(message) => {
            console::write(b"ssh: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
    };

    let mut buffer = [0u8; 16];
    let length = address.write(&mut buffer);
    console::write(b"ssh: connecting to ");
    console::write(&buffer[..length]);
    console::write(b":");
    console::write_number(port as u64);
    console::write(b"\r\n");
    let stream = match TcpStream::connect(address, port) {
        Ok(stream) => stream,
        Err(message) => {
            console::write(b"ssh: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
    };
    let mut session = match Session::new(stream) {
        Ok(session) => session,
        Err(message) => {
            console::write(b"ssh: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            return 1;
        }
    };
    let mut input = Input::new(uefi_input);

    console::write(b"ssh: exchanging keys\r\n");
    let result = handshake(&mut session, &mut input, &target[..target_len])
        .and_then(|_| authenticate(&mut session, &mut input, user))
        .and_then(|_| run_session(&mut session, &mut input));
    session.stream.close();
    match result {
        Ok(()) => 0,
        Err(message) => {
            console::write(b"ssh: ");
            console::write(message.as_bytes());
            console::write(b"\r\n");
            1
        }
    }
}
