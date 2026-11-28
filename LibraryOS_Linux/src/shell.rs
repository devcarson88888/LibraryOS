use crate::{arch::x86_64, console, keyboard};

const MAX_LINE_LENGTH: usize = 256;
const PROMPT: &[u8] = b"libraryos> ";

pub fn run() -> ! {
    let mut shell = Shell::new();
    let mut keyboard_input = keyboard::Keyboard::new();
    keyboard_input.init();
    console::write(b"\r\nLibraryOS kernel shell\r\nType 'help' for available commands.\r\n");
    print_prompt();

    loop {
        let byte = keyboard_input.poll().or_else(console::serial_read_byte);
        let Some(byte) = byte else {
            unsafe { x86_64::pause() };
            continue;
        };

        match shell.input(byte) {
            InputAction::None => {}
            InputAction::Echo => console::write(&[byte]),
            InputAction::Backspace => console::write(b"\x08 \x08"),
            InputAction::Execute => {
                console::write(b"\r\n");
                if !execute(shell.command()) {
                    x86_64::halt_forever();
                }
                print_prompt();
            }
            InputAction::Cancel => {
                console::write(b"^C\r\n");
                print_prompt();
            }
            InputAction::Overflow => {
                console::write(b"\x07\r\nshell: input too long\r\n");
                print_prompt();
            }
        }
    }
}

fn print_prompt() {
    console::write(PROMPT);
}

fn execute(line: &[u8]) -> bool {
    let (name, arguments) = split_command(line);
    match name {
        b"" => {}
        b"help" => console::write(
            b"LibraryOS shell commands:\r\n  help          Show this help\r\n  echo [text]   Print text\r\n  uname         Print the OS name\r\n  exit          Halt the kernel\r\n",
        ),
        b"echo" => {
            console::write(arguments);
            console::write(b"\r\n");
        }
        b"uname" => console::write(b"LibraryOS\r\n"),
        b"exit" => {
            console::write(b"LibraryOS: shell halted\r\n");
            return false;
        }
        _ => {
            console::write(b"shell: command not found: ");
            console::write(name);
            console::write(b"\r\n");
        }
    }
    true
}

fn split_command(line: &[u8]) -> (&[u8], &[u8]) {
    let line = trim_spaces(line);
    let separator = line
        .iter()
        .position(|&byte| byte == b' ')
        .unwrap_or(line.len());
    (&line[..separator], trim_spaces(&line[separator..]))
}

fn trim_spaces(mut bytes: &[u8]) -> &[u8] {
    while bytes.first() == Some(&b' ') {
        bytes = &bytes[1..];
    }
    while bytes.last() == Some(&b' ') {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputAction {
    None,
    Echo,
    Backspace,
    Execute,
    Cancel,
    Overflow,
}

struct Shell {
    line: [u8; MAX_LINE_LENGTH],
    command: [u8; MAX_LINE_LENGTH],
    line_length: usize,
    command_length: usize,
    ignore_lf: bool,
}

impl Shell {
    const fn new() -> Self {
        Self {
            line: [0; MAX_LINE_LENGTH],
            command: [0; MAX_LINE_LENGTH],
            line_length: 0,
            command_length: 0,
            ignore_lf: false,
        }
    }

    fn input(&mut self, byte: u8) -> InputAction {
        match byte {
            b'\n' if self.ignore_lf => {
                self.ignore_lf = false;
                InputAction::None
            }
            b'\r' => {
                self.ignore_lf = true;
                self.finish_line();
                InputAction::Execute
            }
            b'\n' => {
                self.ignore_lf = false;
                self.finish_line();
                InputAction::Execute
            }
            3 => {
                self.ignore_lf = false;
                self.line_length = 0;
                InputAction::Cancel
            }
            8 | 127 => {
                self.ignore_lf = false;
                if self.line_length == 0 {
                    InputAction::None
                } else {
                    self.line_length -= 1;
                    InputAction::Backspace
                }
            }
            32..=126 => {
                self.ignore_lf = false;
                if self.line_length == MAX_LINE_LENGTH {
                    self.line_length = 0;
                    self.ignore_lf = false;
                    return InputAction::Overflow;
                }
                self.line[self.line_length] = byte;
                self.line_length += 1;
                InputAction::Echo
            }
            _ => {
                self.ignore_lf = false;
                InputAction::None
            }
        }
    }

    fn finish_line(&mut self) {
        self.command_length = self.line_length;
        self.command[..self.command_length].copy_from_slice(&self.line[..self.line_length]);
        self.line_length = 0;
    }

    fn command(&self) -> &[u8] {
        &self.command[..self.command_length]
    }
}

#[cfg(test)]
mod tests {
    use super::{split_command, InputAction, Shell, MAX_LINE_LENGTH};

    #[test]
    fn carriage_return_executes_and_following_line_feed_is_ignored() {
        let mut shell = Shell::new();
        for &byte in b"echo hi" {
            shell.input(byte);
        }
        assert_eq!(shell.input(b'\r'), InputAction::Execute);
        assert_eq!(shell.command(), b"echo hi");
        assert_eq!(shell.input(b'\n'), InputAction::None);
    }

    #[test]
    fn backspace_removes_the_last_character() {
        let mut shell = Shell::new();
        shell.input(b'a');
        assert_eq!(shell.input(8), InputAction::Backspace);
        shell.input(b'b');
        shell.input(b'\r');
        assert_eq!(shell.command(), b"b");
    }

    #[test]
    fn control_c_discards_the_current_line() {
        let mut shell = Shell::new();
        shell.input(b'x');
        assert_eq!(shell.input(3), InputAction::Cancel);
        shell.input(b'y');
        shell.input(b'\r');
        assert_eq!(shell.command(), b"y");
    }

    #[test]
    fn overlong_input_is_rejected_and_reset() {
        let mut shell = Shell::new();
        for _ in 0..MAX_LINE_LENGTH {
            shell.input(b'a');
        }
        assert_eq!(shell.input(b'b'), InputAction::Overflow);
        shell.input(b'\r');
        assert!(shell.command().is_empty());
    }

    #[test]
    fn command_parser_trims_spaces_and_preserves_arguments() {
        assert_eq!(
            split_command(b"  echo   hello world "),
            (b"echo".as_slice(), b"hello world".as_slice())
        );
    }
}
