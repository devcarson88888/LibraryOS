use crate::{arch::x86_64, console, keyboard, memory, syscall::OS_RELEASE};

const MAX_LINE_LENGTH: usize = 256;
const PROMPT: &[u8] = b"libraryos> ";
const OS_NAME: &[u8] = b"LibraryOS";
const OS_VERSION: &[u8] = b"0.1";
const ARCH_NAME: &[u8] = b"x86_64";
const UNAME_ALL: &[u8] = b"LibraryOS 0.1 x86_64";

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
            b"LibraryOS shell commands:\r\n  help                Show this help\r\n  echo [text]         Print text\r\n  uname [-a|-s|-r|-m] Print system information\r\n  pwd                 Print the virtual root path\r\n  whoami              Print the current kernel user\r\n  ls [path]           List built-in virtual files\r\n  cat <path>          Print /etc/os-release\r\n  free [-b|-k|-m]     Print memory usage\r\n  clear               Clear the console\r\n  exit                Halt the kernel\r\n",
        ),
        b"echo" => {
            console::write(arguments);
            console::write(b"\r\n");
        }
        b"uname" => print_uname(arguments),
        b"pwd" => console::write(b"/\r\n"),
        b"whoami" => console::write(b"root\r\n"),
        b"ls" => print_listing(arguments),
        b"cat" => print_cat(arguments),
        b"free" => print_free(arguments),
        b"clear" => console::clear(),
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

fn print_uname(arguments: &[u8]) {
    let Some(value) = uname_value(arguments) else {
        console::write(b"uname: invalid option\r\n");
        return;
    };
    console::write(value);
    console::write(b"\r\n");
}

fn uname_value(arguments: &[u8]) -> Option<&'static [u8]> {
    match arguments {
        b"" | b"-s" => Some(OS_NAME),
        b"-r" => Some(OS_VERSION),
        b"-m" => Some(ARCH_NAME),
        b"-a" => Some(UNAME_ALL),
        _ => None,
    }
}

fn print_listing(arguments: &[u8]) {
    let path = if arguments.is_empty() {
        b"/".as_slice()
    } else {
        arguments
    };
    match virtual_path(path) {
        Some(VirtualPath::Root) => console::write(b"etc/\r\ninit\r\n"),
        Some(VirtualPath::Etc) => console::write(b"os-release\r\n"),
        Some(VirtualPath::OsRelease | VirtualPath::Init) => {
            console::write(path);
            console::write(b"\r\n");
        }
        None => print_path_error(b"ls", path, b"No such file or directory"),
    }
}

fn print_cat(arguments: &[u8]) {
    if arguments.is_empty() {
        console::write(b"cat: missing file operand\r\n");
        return;
    }
    match virtual_path(arguments) {
        Some(VirtualPath::OsRelease) => {
            let text = OS_RELEASE.strip_suffix(b"\n").unwrap_or(OS_RELEASE);
            for line in text.split(|&byte| byte == b'\n') {
                console::write(line);
                console::write(b"\r\n");
            }
        }
        Some(VirtualPath::Init) => print_path_error(b"cat", arguments, b"binary file"),
        Some(VirtualPath::Root | VirtualPath::Etc) => {
            print_path_error(b"cat", arguments, b"Is a directory")
        }
        None => print_path_error(b"cat", arguments, b"No such file or directory"),
    }
}

fn print_free(arguments: &[u8]) {
    let Some((divisor, unit)) = memory_unit(arguments) else {
        console::write(b"free: invalid option\r\n");
        return;
    };
    let total_bytes = memory::total_bytes() as u64;
    let free_bytes = memory::free_bytes() as u64;
    let used_bytes = total_bytes.saturating_sub(free_bytes);
    console::write(b"Mem: ");
    console::write_number(total_bytes / divisor);
    console::write(b" ");
    console::write(unit);
    console::write(b" total, ");
    console::write_number(used_bytes / divisor);
    console::write(b" ");
    console::write(unit);
    console::write(b" used, ");
    console::write_number(free_bytes / divisor);
    console::write(b" ");
    console::write(unit);
    console::write(b" free\r\n");
}

fn memory_unit(arguments: &[u8]) -> Option<(u64, &'static [u8])> {
    match arguments {
        b"" | b"-k" => Some((1024, b"KiB".as_slice())),
        b"-m" => Some((1024 * 1024, b"MiB".as_slice())),
        b"-b" => Some((1, b"B".as_slice())),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VirtualPath {
    Root,
    Etc,
    OsRelease,
    Init,
}

fn virtual_path(path: &[u8]) -> Option<VirtualPath> {
    match path {
        b"" | b"/" => Some(VirtualPath::Root),
        b"/etc" | b"/etc/" => Some(VirtualPath::Etc),
        b"/etc/os-release" => Some(VirtualPath::OsRelease),
        b"/init" | b"init" => Some(VirtualPath::Init),
        _ => None,
    }
}

fn print_path_error(command: &[u8], path: &[u8], message: &[u8]) {
    console::write(command);
    console::write(b": ");
    console::write(path);
    console::write(b": ");
    console::write(message);
    console::write(b"\r\n");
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
    use super::{
        memory_unit, split_command, uname_value, virtual_path, InputAction, Shell, VirtualPath,
        MAX_LINE_LENGTH,
    };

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

    #[test]
    fn uname_options_return_the_expected_fields() {
        assert_eq!(uname_value(b""), Some(b"LibraryOS".as_slice()));
        assert_eq!(uname_value(b"-s"), Some(b"LibraryOS".as_slice()));
        assert_eq!(uname_value(b"-r"), Some(b"0.1".as_slice()));
        assert_eq!(uname_value(b"-m"), Some(b"x86_64".as_slice()));
        assert_eq!(uname_value(b"-a"), Some(b"LibraryOS 0.1 x86_64".as_slice()));
        assert_eq!(uname_value(b"-x"), None);
    }

    #[test]
    fn virtual_paths_match_the_builtin_filesystem() {
        assert_eq!(virtual_path(b"/"), Some(VirtualPath::Root));
        assert_eq!(virtual_path(b"/etc"), Some(VirtualPath::Etc));
        assert_eq!(
            virtual_path(b"/etc/os-release"),
            Some(VirtualPath::OsRelease)
        );
        assert_eq!(virtual_path(b"/init"), Some(VirtualPath::Init));
        assert_eq!(virtual_path(b"init"), Some(VirtualPath::Init));
        assert_eq!(virtual_path(b"/missing"), None);
    }

    #[test]
    fn free_options_select_bytes_kibibytes_or_mebibytes() {
        assert_eq!(memory_unit(b""), Some((1024, b"KiB".as_slice())));
        assert_eq!(memory_unit(b"-k"), Some((1024, b"KiB".as_slice())));
        assert_eq!(memory_unit(b"-m"), Some((1024 * 1024, b"MiB".as_slice())));
        assert_eq!(memory_unit(b"-b"), Some((1, b"B".as_slice())));
        assert_eq!(memory_unit(b"-x"), None);
    }
}
