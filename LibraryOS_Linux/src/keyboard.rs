use crate::arch::x86_64;
use crate::uefi::{InputKey, SimpleTextInputProtocol, EFI_SUCCESS};

const STATUS_PORT: u16 = 0x64;
const DATA_PORT: u16 = 0x60;
const OUTPUT_FULL: u8 = 0x01;
const INPUT_FULL: u8 = 0x02;
const AUXILIARY: u8 = 0x20;
const CONTROLLER_ERROR: u8 = 0xc0;
const KEYBOARD_CLOCK_DISABLE: u8 = 0x10;
const MOUSE_CLOCK_DISABLE: u8 = 0x20;
const KEYBOARD_IRQ: u8 = 0x01;
const MOUSE_IRQ: u8 = 0x02;
const TRANSLATION: u8 = 0x40;
const ACK: u8 = 0xfa;
const SET_DEFAULTS: u8 = 0xf6;
const SET_SCANCODE_SET: u8 = 0xf0;
const SCANCODE_SET_2: u8 = 0x02;
const ENABLE_SCANNING: u8 = 0xf4;
const POLL_LIMIT: usize = 100_000;

const DIGITS: &[u8; 10] = b"1234567890";
const SHIFTED_DIGITS: &[u8; 10] = b"!@#$%^&*()";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    Byte(u8),
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    Escape,
}

pub struct Keyboard {
    shift: bool,
    control: bool,
    caps_lock: bool,
    extended: bool,
}

impl Keyboard {
    pub const fn new() -> Self {
        Self {
            shift: false,
            control: false,
            caps_lock: false,
            extended: false,
        }
    }

    pub fn init(&mut self) {
        drain_output();
        if let Some(configuration) = read_configuration() {
            // Polling uses translated set-1 bytes; mouse traffic is not needed by the shell.
            let configuration = (configuration | TRANSLATION | MOUSE_CLOCK_DISABLE)
                & !(KEYBOARD_IRQ | MOUSE_IRQ | KEYBOARD_CLOCK_DISABLE);
            if write_configuration(configuration) {
                drain_output();
            }
        }
        let _ = keyboard_command(SET_DEFAULTS);
        if keyboard_command(SET_SCANCODE_SET) {
            let _ = keyboard_command(SCANCODE_SET_2);
        }
        let _ = keyboard_command(ENABLE_SCANNING);
        drain_output();
        *self = Self::new();
    }

    pub fn poll_uefi(&mut self, protocol: *mut SimpleTextInputProtocol) -> Option<u8> {
        match self.poll_event_uefi(protocol) {
            Some(KeyEvent::Byte(byte)) => Some(byte),
            _ => None,
        }
    }

    pub fn poll_event_uefi(&mut self, protocol: *mut SimpleTextInputProtocol) -> Option<KeyEvent> {
        if protocol.is_null() {
            return None;
        }
        let mut key = InputKey {
            scan_code: 0,
            unicode_char: 0,
        };
        let status = unsafe { ((*protocol).read_key_stroke)(protocol, &mut key) };
        if status != EFI_SUCCESS {
            return None;
        }
        Self::decode_uefi_event(key)
    }

    fn decode_uefi_event(key: InputKey) -> Option<KeyEvent> {
        if key.unicode_char != 0 {
            return Self::decode_uefi_key(key).map(KeyEvent::Byte);
        }
        match key.scan_code {
            1 => Some(KeyEvent::Up),
            2 => Some(KeyEvent::Down),
            3 => Some(KeyEvent::Right),
            4 => Some(KeyEvent::Left),
            5 => Some(KeyEvent::Home),
            6 => Some(KeyEvent::End),
            8 => Some(KeyEvent::Delete),
            9 => Some(KeyEvent::PageUp),
            10 => Some(KeyEvent::PageDown),
            22 => Some(KeyEvent::Escape),
            _ => None,
        }
    }

    fn decode_uefi_key(key: InputKey) -> Option<u8> {
        if key.scan_code != 0 && key.unicode_char == 0 {
            return None;
        }
        let byte = match key.unicode_char {
            0x000a => b'\r',
            0x007f => 8,
            value if value < 0x80 => value as u8,
            _ => return None,
        };
        match byte {
            0x03 | 0x08 | 0x09 | 0x0d | 0x1b => Some(byte),
            0x20..=0x7e => Some(byte),
            _ => None,
        }
    }

    pub fn poll(&mut self) -> Option<u8> {
        match self.poll_event() {
            Some(KeyEvent::Byte(byte)) => Some(byte),
            _ => None,
        }
    }

    pub fn poll_event(&mut self) -> Option<KeyEvent> {
        for _ in 0..32 {
            let status = unsafe { x86_64::inb(STATUS_PORT) };
            if status & OUTPUT_FULL == 0 {
                return None;
            }
            if status & (AUXILIARY | CONTROLLER_ERROR) != 0 {
                unsafe { x86_64::inb(DATA_PORT) };
                continue;
            }
            if let Some(event) = self.decode_event(unsafe { x86_64::inb(DATA_PORT) }) {
                return Some(event);
            }
        }
        None
    }

    fn decode_event(&mut self, code: u8) -> Option<KeyEvent> {
        self.decode_key(code)
    }

    #[cfg(test)]
    fn decode(&mut self, code: u8) -> Option<u8> {
        match self.decode_key(code) {
            Some(KeyEvent::Byte(byte)) => Some(byte),
            _ => None,
        }
    }

    fn decode_key(&mut self, code: u8) -> Option<KeyEvent> {
        if code == 0xe0 || code == 0xe1 {
            self.extended = true;
            return None;
        }
        let extended = core::mem::replace(&mut self.extended, false);
        if code & 0x80 != 0 {
            match code & 0x7f {
                0x2a | 0x36 => self.shift = false,
                0x1d => self.control = false,
                _ => {}
            }
            return None;
        }
        if extended {
            return match code {
                0x48 => Some(KeyEvent::Up),
                0x50 => Some(KeyEvent::Down),
                0x4b => Some(KeyEvent::Left),
                0x4d => Some(KeyEvent::Right),
                0x47 => Some(KeyEvent::Home),
                0x4f => Some(KeyEvent::End),
                0x49 => Some(KeyEvent::PageUp),
                0x51 => Some(KeyEvent::PageDown),
                0x53 => Some(KeyEvent::Delete),
                0x1c => Some(KeyEvent::Byte(b'\r')),
                0x01 => Some(KeyEvent::Escape),
                _ => None,
            };
        }

        match code {
            0x2a | 0x36 => {
                self.shift = true;
                None
            }
            0x1d => {
                self.control = true;
                None
            }
            0x3a => {
                self.caps_lock = !self.caps_lock;
                None
            }
            0x1c => Some(KeyEvent::Byte(b'\r')),
            0x0e => Some(KeyEvent::Byte(8)),
            0x0f => Some(KeyEvent::Byte(b'\t')),
            0x01 => Some(KeyEvent::Escape),
            _ if self.control => map_code(code, false, false).and_then(|byte| {
                byte.is_ascii_lowercase()
                    .then_some(KeyEvent::Byte(byte & 0x1f))
            }),
            _ => map_code(code, self.shift, self.caps_lock).map(KeyEvent::Byte),
        }
    }
}

fn map_code(code: u8, shift: bool, caps_lock: bool) -> Option<u8> {
    match code {
        0x02..=0x0b => {
            let index = (code - 0x02) as usize;
            Some(if shift {
                SHIFTED_DIGITS[index]
            } else {
                DIGITS[index]
            })
        }
        0x0c => Some(if shift { b'_' } else { b'-' }),
        0x0d => Some(if shift { b'+' } else { b'=' }),
        0x10..=0x19 => Some(letter(
            b"qwertyuiop"[(code - 0x10) as usize],
            shift,
            caps_lock,
        )),
        0x1a => Some(if shift { b'{' } else { b'[' }),
        0x1b => Some(if shift { b'}' } else { b']' }),
        0x1e..=0x26 => Some(letter(
            b"asdfghjkl"[(code - 0x1e) as usize],
            shift,
            caps_lock,
        )),
        0x27 => Some(if shift { b':' } else { b';' }),
        0x28 => Some(if shift { b'"' } else { b'\'' }),
        0x29 => Some(if shift { b'~' } else { b'`' }),
        0x2b => Some(if shift { b'|' } else { b'\\' }),
        0x2c..=0x32 => Some(letter(b"zxcvbnm"[(code - 0x2c) as usize], shift, caps_lock)),
        0x33 => Some(if shift { b'<' } else { b',' }),
        0x34 => Some(if shift { b'>' } else { b'.' }),
        0x35 => Some(if shift { b'?' } else { b'/' }),
        0x39 => Some(b' '),
        _ => None,
    }
}

fn letter(code: u8, shift: bool, caps_lock: bool) -> u8 {
    if shift ^ caps_lock {
        code - 32
    } else {
        code
    }
}

fn drain_output() {
    for _ in 0..32 {
        if unsafe { x86_64::inb(STATUS_PORT) } & OUTPUT_FULL == 0 {
            break;
        }
        unsafe { x86_64::inb(DATA_PORT) };
    }
}

fn keyboard_command(command: u8) -> bool {
    if !wait_for_input() {
        return false;
    }
    unsafe { x86_64::outb(DATA_PORT, command) };

    for _ in 0..POLL_LIMIT {
        let status = unsafe { x86_64::inb(STATUS_PORT) };
        if status & OUTPUT_FULL == 0 {
            unsafe { x86_64::pause() };
            continue;
        }
        let response = unsafe { x86_64::inb(DATA_PORT) };
        if status & (AUXILIARY | CONTROLLER_ERROR) != 0 {
            continue;
        }
        return response == ACK;
    }
    false
}

fn read_configuration() -> Option<u8> {
    if !wait_for_input() {
        return None;
    }
    unsafe { x86_64::outb(STATUS_PORT, 0x20) };

    for _ in 0..POLL_LIMIT {
        let status = unsafe { x86_64::inb(STATUS_PORT) };
        if status & CONTROLLER_ERROR != 0 {
            unsafe { x86_64::inb(DATA_PORT) };
            return None;
        }
        if status & AUXILIARY != 0 {
            unsafe { x86_64::inb(DATA_PORT) };
            continue;
        }
        if status & OUTPUT_FULL != 0 {
            return Some(unsafe { x86_64::inb(DATA_PORT) });
        }
        unsafe { x86_64::pause() };
    }
    None
}

fn write_configuration(configuration: u8) -> bool {
    if !wait_for_input() {
        return false;
    }
    unsafe { x86_64::outb(STATUS_PORT, 0x60) };
    if !wait_for_input() {
        return false;
    }
    unsafe { x86_64::outb(DATA_PORT, configuration) };
    true
}

fn wait_for_input() -> bool {
    for _ in 0..POLL_LIMIT {
        if unsafe { x86_64::inb(STATUS_PORT) } & INPUT_FULL == 0 {
            return true;
        }
        unsafe { x86_64::pause() };
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{InputKey, KeyEvent, Keyboard};

    #[test]
    fn uefi_printable_ascii_is_preserved() {
        for byte in b' '..=b'~' {
            let key = InputKey {
                scan_code: 0,
                unicode_char: u16::from(byte),
            };
            assert_eq!(Keyboard::decode_uefi_key(key), Some(byte));
        }
    }

    #[test]
    fn uefi_control_keys_match_shell_input() {
        for (unicode, expected) in [
            (3, 3),
            (8, 8),
            (9, b'\t'),
            (10, b'\r'),
            (13, b'\r'),
            (127, 8),
        ] {
            let key = InputKey {
                scan_code: 0,
                unicode_char: unicode,
            };
            assert_eq!(Keyboard::decode_uefi_key(key), Some(expected));
        }
    }

    #[test]
    fn uefi_scan_only_and_non_ascii_keys_are_ignored() {
        assert_eq!(
            Keyboard::decode_uefi_key(InputKey {
                scan_code: 1,
                unicode_char: 0,
            }),
            None
        );
        assert_eq!(
            Keyboard::decode_uefi_key(InputKey {
                scan_code: 0,
                unicode_char: 0x4e2d,
            }),
            None
        );
    }

    #[test]
    fn letters_respect_shift_and_caps_lock() {
        let mut keyboard = Keyboard::new();
        assert_eq!(keyboard.decode(0x1e), Some(b'a'));
        keyboard.decode(0x2a);
        assert_eq!(keyboard.decode(0x1e), Some(b'A'));
        keyboard.decode(0xaa);
        keyboard.decode(0x3a);
        assert_eq!(keyboard.decode(0x1e), Some(b'A'));
        keyboard.decode(0x2a);
        assert_eq!(keyboard.decode(0x1e), Some(b'a'));
    }

    #[test]
    fn enter_backspace_and_space_are_decoded() {
        let mut keyboard = Keyboard::new();
        assert_eq!(keyboard.decode(0x1c), Some(b'\r'));
        assert_eq!(keyboard.decode(0x0e), Some(8));
        assert_eq!(keyboard.decode(0x39), Some(b' '));
    }

    #[test]
    fn control_c_produces_the_shell_interrupt_byte() {
        let mut keyboard = Keyboard::new();
        keyboard.decode(0x1d);
        assert_eq!(keyboard.decode(0x2e), Some(3));
        keyboard.decode(0x9d);
        assert_eq!(keyboard.decode(0x2e), Some(b'c'));
    }

    #[test]
    fn shifted_punctuation_is_decoded() {
        let mut keyboard = Keyboard::new();
        keyboard.decode(0x2a);
        assert_eq!(keyboard.decode(0x02), Some(b'!'));
        assert_eq!(keyboard.decode(0x0c), Some(b'_'));
        assert_eq!(keyboard.decode(0x35), Some(b'?'));
    }

    #[test]
    fn key_releases_do_not_produce_characters() {
        let mut keyboard = Keyboard::new();
        assert_eq!(keyboard.decode(0x9e), None);
        keyboard.decode(0x2a);
        keyboard.decode(0xaa);
        assert_eq!(keyboard.decode(0x1e), Some(b'a'));
    }

    #[test]
    fn extended_navigation_keys_are_decoded() {
        let mut keyboard = Keyboard::new();
        assert_eq!(keyboard.decode_event(0xe0), None);
        assert_eq!(keyboard.decode_event(0x48), Some(KeyEvent::Up));
        assert_eq!(keyboard.decode_event(0xe0), None);
        assert_eq!(keyboard.decode_event(0x50), Some(KeyEvent::Down));
        assert_eq!(keyboard.decode_event(0xe0), None);
        assert_eq!(keyboard.decode_event(0x1c), Some(KeyEvent::Byte(b'\r')));
    }

    #[test]
    fn uefi_scan_codes_navigate_the_installer() {
        assert_eq!(
            Keyboard::decode_uefi_event(InputKey {
                scan_code: 1,
                unicode_char: 0,
            }),
            Some(KeyEvent::Up)
        );
        assert_eq!(
            Keyboard::decode_uefi_event(InputKey {
                scan_code: 2,
                unicode_char: 0,
            }),
            Some(KeyEvent::Down)
        );
    }
}
