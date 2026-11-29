use crate::{arch::x86_64, console, installer, keyboard, memory, rtc, uefi, vfs};

const MAX_LINE_LENGTH: usize = 256;
const MAX_WORDS: usize = 16;
const MAX_WORD_LENGTH: usize = 128;
const MAX_VARIABLES: usize = 12;
const MAX_ALIASES: usize = 8;
const MAX_HISTORY: usize = 8;
const MAX_DIRECTORIES: usize = 8;
const PROMPT: &[u8] = b"libraryos> ";
const OS_NAME: &[u8] = b"LibraryOS";
const OS_VERSION: &[u8] = b"0.1";
const ARCH_NAME: &[u8] = b"x86_64";
const UNAME_ALL: &[u8] = b"LibraryOS 0.1 x86_64";
type UefiInput = Option<core::ptr::NonNull<uefi::SimpleTextInputProtocol>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellExit {
    Halt,
    StartKernel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SerialEscape {
    None,
    Escape,
    Csi,
}

struct SerialInput {
    escape: SerialEscape,
    idle: usize,
}

impl SerialInput {
    const fn new() -> Self {
        Self {
            escape: SerialEscape::None,
            idle: 0,
        }
    }

    fn poll(&mut self) -> Option<keyboard::KeyEvent> {
        loop {
            if let Some(byte) = console::serial_read_byte() {
                return self.decode_serial(byte);
            }
            if self.escape == SerialEscape::None {
                return None;
            }
            self.idle += 1;
            if self.idle >= 512 {
                self.escape = SerialEscape::None;
                self.idle = 0;
                return Some(keyboard::KeyEvent::Escape);
            }
            unsafe { x86_64::pause() };
        }
    }

    fn decode_serial(&mut self, byte: u8) -> Option<keyboard::KeyEvent> {
        self.idle = 0;
        match self.escape {
            SerialEscape::None => {
                if byte == 0x1b {
                    self.escape = SerialEscape::Escape;
                    None
                } else {
                    Some(keyboard::KeyEvent::Byte(byte))
                }
            }
            SerialEscape::Escape => {
                self.escape = if byte == b'[' {
                    SerialEscape::Csi
                } else {
                    SerialEscape::None
                };
                (byte != b'[').then_some(keyboard::KeyEvent::Byte(byte))
            }
            SerialEscape::Csi => {
                self.escape = SerialEscape::None;
                match byte {
                    b'A' => Some(keyboard::KeyEvent::Up),
                    b'B' => Some(keyboard::KeyEvent::Down),
                    b'C' => Some(keyboard::KeyEvent::Right),
                    b'D' => Some(keyboard::KeyEvent::Left),
                    b'H' => Some(keyboard::KeyEvent::Home),
                    b'F' => Some(keyboard::KeyEvent::End),
                    _ => None,
                }
            }
        }
    }
}

pub fn run() -> ! {
    match run_shell(false, None) {
        ShellExit::Halt => x86_64::halt_forever(),
        ShellExit::StartKernel => {
            console::write(b"shell: run-init is only available in the live UEFI shell\r\n");
            x86_64::halt_forever();
        }
    }
}

pub fn run_live(con_in: *mut uefi::SimpleTextInputProtocol) -> ShellExit {
    run_shell(true, core::ptr::NonNull::new(con_in))
}

fn run_shell(live: bool, uefi_input: UefiInput) -> ShellExit {
    let mut shell = Shell::new();
    shell.uefi_input = uefi_input;
    let mut keyboard_input = keyboard::Keyboard::new();
    let mut serial_input = SerialInput::new();
    if uefi_input.is_none() {
        keyboard_input.init();
    }
    if live {
        console::write(b"\r\nLibraryOS live shell\r\nType 'help' for available commands.\r\n");
    } else {
        console::write(b"\r\nLibraryOS kernel shell\r\nType 'help' for available commands.\r\n");
    }
    print_prompt(&mut shell);

    loop {
        let event = if let Some(input) = uefi_input {
            keyboard_input.poll_event_uefi(input.as_ptr())
        } else {
            keyboard_input.poll_event()
        }
        .or_else(|| serial_input.poll());
        let Some(event) = event else {
            unsafe { x86_64::pause() };
            continue;
        };

        match shell.input_event(event) {
            InputAction::None => {}
            InputAction::Echo => {
                if let keyboard::KeyEvent::Byte(byte) = event {
                    console::write(&[byte]);
                }
                shell.rendered_length += 1;
            }
            InputAction::Backspace => {
                console::write(b"\x08 \x08");
                shell.rendered_length = shell.rendered_length.saturating_sub(1);
            }
            InputAction::Redraw => redraw_line(&mut shell),
            InputAction::Execute => {
                console::write(b"\r\n");
                if !shell.execute_current() {
                    return if shell.start_kernel {
                        ShellExit::StartKernel
                    } else {
                        ShellExit::Halt
                    };
                }
                print_prompt(&mut shell);
            }
            InputAction::Cancel => {
                console::write(b"^C\r\n");
                print_prompt(&mut shell);
            }
            InputAction::Overflow => {
                console::write(b"\x07\r\nshell: input too long\r\n");
                print_prompt(&mut shell);
            }
        }
    }
}

fn print_prompt(shell: &mut Shell) {
    shell.rendered_length = 0;
    console::write(PROMPT);
}

fn redraw_line(shell: &mut Shell) {
    console::write(b"\r");
    console::write(PROMPT);
    console::write(&shell.line[..shell.line_length]);
    for _ in shell.line_length..shell.rendered_length {
        console::write(b" ");
    }
    console::write(b"\r");
    console::write(PROMPT);
    console::write(&shell.line[..shell.cursor]);
    shell.rendered_length = shell.line_length;
}

#[derive(Clone, Copy)]
struct StoredText {
    bytes: [u8; 96],
    length: usize,
}

impl StoredText {
    const EMPTY: Self = Self {
        bytes: [0; 96],
        length: 0,
    };

    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > 96 {
            return None;
        }
        let mut stored = Self::EMPTY;
        stored.bytes[..bytes.len()].copy_from_slice(bytes);
        stored.length = bytes.len();
        Some(stored)
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

#[derive(Clone, Copy)]
struct Variable {
    name: [u8; 32],
    name_length: usize,
    value: StoredText,
    exported: bool,
    readonly: bool,
}

const EMPTY_VARIABLE: Variable = Variable {
    name: [0; 32],
    name_length: 0,
    value: StoredText::EMPTY,
    exported: false,
    readonly: false,
};

#[derive(Clone, Copy)]
struct Alias {
    name: [u8; 32],
    name_length: usize,
    value: StoredText,
}

const EMPTY_ALIAS: Alias = Alias {
    name: [0; 32],
    name_length: 0,
    value: StoredText::EMPTY,
};

struct Shell {
    line: [u8; MAX_LINE_LENGTH],
    command: [u8; MAX_LINE_LENGTH],
    line_length: usize,
    cursor: usize,
    rendered_length: usize,
    command_length: usize,
    ignore_lf: bool,
    current_directory: [u8; MAX_LINE_LENGTH],
    current_directory_length: usize,
    previous_directory: [u8; MAX_LINE_LENGTH],
    previous_directory_length: usize,
    directories: [[u8; MAX_LINE_LENGTH]; MAX_DIRECTORIES],
    directory_lengths: [usize; MAX_DIRECTORIES],
    directory_count: usize,
    variables: [Variable; MAX_VARIABLES],
    variable_count: usize,
    aliases: [Alias; MAX_ALIASES],
    alias_count: usize,
    history: [[u8; MAX_LINE_LENGTH]; MAX_HISTORY],
    history_lengths: [usize; MAX_HISTORY],
    history_count: usize,
    history_next: usize,
    history_position: usize,
    history_draft: [u8; MAX_LINE_LENGTH],
    history_draft_length: usize,
    last_status: i64,
    umask: u16,
    script_depth: usize,
    start_kernel: bool,
    uefi_input: UefiInput,
}

impl Shell {
    fn new() -> Self {
        let mut shell = Self {
            line: [0; MAX_LINE_LENGTH],
            command: [0; MAX_LINE_LENGTH],
            line_length: 0,
            cursor: 0,
            rendered_length: 0,
            command_length: 0,
            ignore_lf: false,
            current_directory: [0; MAX_LINE_LENGTH],
            current_directory_length: 1,
            previous_directory: [0; MAX_LINE_LENGTH],
            previous_directory_length: 1,
            directories: [[0; MAX_LINE_LENGTH]; MAX_DIRECTORIES],
            directory_lengths: [0; MAX_DIRECTORIES],
            directory_count: 0,
            variables: [EMPTY_VARIABLE; MAX_VARIABLES],
            variable_count: 0,
            aliases: [EMPTY_ALIAS; MAX_ALIASES],
            alias_count: 0,
            history: [[0; MAX_LINE_LENGTH]; MAX_HISTORY],
            history_lengths: [0; MAX_HISTORY],
            history_count: 0,
            history_next: 0,
            history_position: 0,
            history_draft: [0; MAX_LINE_LENGTH],
            history_draft_length: 0,
            last_status: 0,
            umask: 0o022,
            script_depth: 0,
            start_kernel: false,
            uefi_input: None,
        };
        shell.current_directory[0] = b'/';
        shell.previous_directory[0] = b'/';
        shell.set_variable(b"HOME", b"/", false);
        shell.set_variable(b"PWD", b"/", false);
        shell.set_variable(b"OLDPWD", b"/", false);
        shell.set_variable(b"SHELL", b"libraryos", false);
        shell.set_variable(b"USER", b"root", false);
        for name in [b"HOME".as_slice(), b"PWD", b"OLDPWD", b"SHELL", b"USER"] {
            if let Some(variable) = shell.variable_mut(name) {
                variable.exported = true;
            }
        }
        shell
    }

    fn input_event(&mut self, event: keyboard::KeyEvent) -> InputAction {
        match event {
            keyboard::KeyEvent::Byte(byte) => self.input(byte),
            keyboard::KeyEvent::Up => self.history_up(),
            keyboard::KeyEvent::Down => self.history_down(),
            keyboard::KeyEvent::Left => {
                if self.cursor != 0 {
                    self.cursor -= 1;
                    InputAction::Redraw
                } else {
                    InputAction::None
                }
            }
            keyboard::KeyEvent::Right => {
                if self.cursor < self.line_length {
                    self.cursor += 1;
                    InputAction::Redraw
                } else {
                    InputAction::None
                }
            }
            keyboard::KeyEvent::Home => {
                if self.cursor != 0 {
                    self.cursor = 0;
                    InputAction::Redraw
                } else {
                    InputAction::None
                }
            }
            keyboard::KeyEvent::End => {
                if self.cursor != self.line_length {
                    self.cursor = self.line_length;
                    InputAction::Redraw
                } else {
                    InputAction::None
                }
            }
            keyboard::KeyEvent::Escape => InputAction::None,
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
                self.reset_line();
                InputAction::Cancel
            }
            8 | 127 => {
                self.ignore_lf = false;
                if self.cursor == 0 {
                    InputAction::None
                } else {
                    self.line
                        .copy_within(self.cursor..self.line_length, self.cursor - 1);
                    self.line_length -= 1;
                    self.cursor -= 1;
                    if self.cursor == self.line_length {
                        InputAction::Backspace
                    } else {
                        InputAction::Redraw
                    }
                }
            }
            32..=126 => {
                self.ignore_lf = false;
                if self.line_length == MAX_LINE_LENGTH {
                    self.reset_line();
                    return InputAction::Overflow;
                }
                self.line
                    .copy_within(self.cursor..self.line_length, self.cursor + 1);
                self.line[self.cursor] = byte;
                self.line_length += 1;
                self.cursor += 1;
                if self.cursor == self.line_length {
                    InputAction::Echo
                } else {
                    InputAction::Redraw
                }
            }
            _ => {
                self.ignore_lf = false;
                InputAction::None
            }
        }
    }

    fn reset_line(&mut self) {
        self.line_length = 0;
        self.cursor = 0;
        self.rendered_length = 0;
        self.history_position = self.history_count;
        self.history_draft_length = 0;
    }

    fn finish_line(&mut self) {
        self.command_length = self.line_length;
        self.command[..self.command_length].copy_from_slice(&self.line[..self.line_length]);
        self.reset_line();
    }

    fn history_up(&mut self) -> InputAction {
        if self.history_count == 0 || self.history_position == 0 {
            return InputAction::None;
        }
        if self.history_position == self.history_count {
            self.history_draft[..self.line_length].copy_from_slice(&self.line[..self.line_length]);
            self.history_draft_length = self.line_length;
        }
        self.history_position -= 1;
        let index = self.history_index(self.history_position);
        let length = self.history_lengths[index];
        let mut entry = [0; MAX_LINE_LENGTH];
        entry[..length].copy_from_slice(&self.history[index][..length]);
        self.replace_line(&entry[..length]);
        InputAction::Redraw
    }

    fn history_down(&mut self) -> InputAction {
        if self.history_position >= self.history_count {
            return InputAction::None;
        }
        self.history_position += 1;
        if self.history_position == self.history_count {
            let mut draft = [0; MAX_LINE_LENGTH];
            draft[..self.history_draft_length]
                .copy_from_slice(&self.history_draft[..self.history_draft_length]);
            self.replace_line(&draft[..self.history_draft_length]);
        } else {
            let index = self.history_index(self.history_position);
            let length = self.history_lengths[index];
            let mut entry = [0; MAX_LINE_LENGTH];
            entry[..length].copy_from_slice(&self.history[index][..length]);
            self.replace_line(&entry[..length]);
        }
        InputAction::Redraw
    }

    fn history_index(&self, position: usize) -> usize {
        if self.history_count == MAX_HISTORY {
            (self.history_next + position) % MAX_HISTORY
        } else {
            position
        }
    }

    fn replace_line(&mut self, bytes: &[u8]) {
        self.line[..bytes.len()].copy_from_slice(bytes);
        self.line_length = bytes.len();
        self.cursor = bytes.len();
    }

    #[cfg(test)]
    fn line(&self) -> &[u8] {
        &self.line[..self.line_length]
    }

    #[cfg(test)]
    fn command(&self) -> &[u8] {
        &self.command[..self.command_length]
    }

    fn execute_current(&mut self) -> bool {
        let mut line = [0u8; MAX_LINE_LENGTH];
        line[..self.command_length].copy_from_slice(&self.command[..self.command_length]);
        let length = self.command_length;
        self.remember_history(&line[..length]);
        self.execute_line(&line[..length])
    }

    fn execute_line(&mut self, line: &[u8]) -> bool {
        let line = trim_spaces(line);
        if let Some(rest) = line.strip_prefix(b"!") {
            if rest.first() == Some(&b' ') || rest.first() == Some(&b'\t') {
                self.execute_line(trim_spaces(rest));
                self.last_status = i64::from(self.last_status == 0);
                return true;
            }
        }
        if contains_pipeline(line) {
            console::write(b"shell: pipelines are not supported\r\n");
            self.last_status = 2;
            return true;
        }
        let (name, arguments) = split_command(line);
        if let Some(alias) = self.alias(name) {
            let mut expanded = [0u8; MAX_LINE_LENGTH];
            let mut length = alias.value.length;
            expanded[..length].copy_from_slice(alias.value.as_slice());
            if !arguments.is_empty() {
                if length + 1 + arguments.len() >= MAX_LINE_LENGTH {
                    self.last_status = 2;
                    return true;
                }
                expanded[length] = b' ';
                length += 1;
                expanded[length..length + arguments.len()].copy_from_slice(arguments);
                length += arguments.len();
            }
            return self.execute_command(&expanded[..length]);
        }
        self.execute_command(line)
    }

    fn execute_command(&mut self, line: &[u8]) -> bool {
        let line = trim_spaces(line);
        let parsed = tokenize(line);
        if parsed.invalid {
            console::write(b"shell: invalid quoting or input is too long\r\n");
            self.last_status = 2;
            return true;
        }
        let name = parsed.word(0).unwrap_or(b"");
        let (_, arguments) = split_command(line);
        match name {
            b"" => self.last_status = 0,
            b"help" => {
                print_help();
                self.last_status = 0;
            }
            b":" | b"true" => self.last_status = 0,
            b"false" => self.last_status = 1,
            b"echo" => {
                print_echo(self, arguments);
                self.last_status = 0;
            }
            b"printf" => self.print_printf(arguments),
            b"pwd" => {
                console::write(self.current_directory());
                console::write(b"\r\n");
                self.last_status = 0;
            }
            b"cd" => self.change_directory(arguments),
            b"pushd" => self.push_directory(arguments),
            b"popd" => self.pop_directory(),
            b"dirs" => self.print_directories(),
            b"ls" => self.last_status = i64::from(!print_listing(self, arguments)),
            b"cat" => self.last_status = i64::from(!print_cat(self, arguments)),
            b"head" => self.last_status = i64::from(!print_head(self, arguments)),
            b"tail" => self.last_status = i64::from(!print_tail(self, arguments)),
            b"wc" => self.last_status = i64::from(!print_wc(self, arguments)),
            b"grep" => self.last_status = print_grep(self, arguments),
            b"test" => self.last_status = i64::from(!test_expression(self, arguments)),
            b"[" => {
                let tokens = tokenize(arguments);
                let valid =
                    tokens.count >= 2 && tokens.word(tokens.count - 1) == Some(b"]".as_slice());
                self.last_status = if valid {
                    i64::from(!test_tokens(self, &tokens, tokens.count - 1))
                } else {
                    console::write(b"[: missing closing ]\r\n");
                    2
                };
            }
            b"uname" => self.last_status = i64::from(!print_uname(arguments)),
            b"date" => self.last_status = i64::from(!print_date(arguments)),
            b"whoami" => {
                console::write(b"root\r\n");
                self.last_status = 0;
            }
            b"free" => self.last_status = i64::from(!print_free(arguments)),
            b"clear" => {
                console::clear();
                self.last_status = 0;
            }
            b"export" => {
                self.print_or_set_variables(arguments, true, false);
            }
            b"readonly" => {
                self.print_or_set_variables(arguments, false, true);
            }
            b"declare" | b"typeset" => {
                self.print_or_set_variables(arguments, false, false);
            }
            b"unset" => {
                self.unset_variables(arguments);
            }
            b"set" => {
                if trim_spaces(arguments).is_empty() {
                    self.print_variables();
                    self.last_status = 0;
                } else {
                    console::write(b"set: options and positional parameters are not supported\r\n");
                    self.last_status = 2;
                }
            }
            b"env" => {
                if trim_spaces(arguments).is_empty() {
                    self.print_environment();
                    self.last_status = 0;
                } else {
                    console::write(b"env: process execution is not available\r\n");
                    self.last_status = 126;
                }
            }
            b"printenv" => {
                self.print_environment_variable(arguments);
            }
            b"alias" => {
                self.print_or_set_alias(arguments);
            }
            b"unalias" => {
                self.remove_alias(arguments);
            }
            b"history" => self.print_history_command(arguments),
            b"type" => {
                self.print_type(arguments);
            }
            b"command" => return self.execute_command_builtin(arguments),
            b"eval" => {
                let tokens = tokenize(arguments);
                return self.execute_words(tokens.words(0, tokens.count));
            }
            b"." | b"source" => self.source_file(arguments),
            b"read" => self.read_variable(arguments),
            b"let" => {
                self.assign_number(arguments);
            }
            b"umask" => {
                self.change_umask(arguments);
            }
            b"ulimit" => self.last_status = i64::from(!print_ulimit(arguments)),
            b"times" => {
                console::write(b"0m0.000s 0m0.000s\r\n0m0.000s 0m0.000s\r\n");
                self.last_status = 0;
            }
            b"time" => {
                let tokens = tokenize(arguments);
                if tokens.count == 0 {
                    console::write(b"time: missing command\r\n");
                    self.last_status = 2;
                } else if self.execute_words(tokens.words(0, tokens.count)) {
                    console::write(b"shell: time measurement is not available\r\n");
                } else {
                    return false;
                }
            }
            b"hash" => self.last_status = print_hash(arguments),
            b"install" => {
                if trim_spaces(arguments) == b"--help" {
                    console::write(
                        b"install: open the LibraryOS volume/disk installation interface\r\n",
                    );
                    self.last_status = 0;
                } else if !trim_spaces(arguments).is_empty() {
                    console::write(b"install: this command takes no arguments\r\n");
                    self.last_status = 2;
                } else {
                    self.last_status = installer::run(
                        self.uefi_input
                            .map_or(core::ptr::null_mut(), |input| input.as_ptr()),
                    );
                }
            }
            b"run-init" => {
                if !trim_spaces(arguments).is_empty() {
                    console::write(b"run-init: this command takes no arguments\r\n");
                    self.last_status = 2;
                } else {
                    console::write(b"LibraryOS: leaving live shell and starting kernel mode\r\n");
                    self.last_status = 0;
                    self.start_kernel = true;
                    return false;
                }
            }
            b"jobs" | b"fg" | b"bg" | b"wait" | b"disown" | b"suspend" => {
                console::write(b"shell: no jobs in the single-process kernel\r\n");
                self.last_status = 1;
            }
            b"kill" => {
                console::write(b"shell: no jobs to signal\r\n");
                self.last_status = 1;
            }
            b"exit" | b"logout" => {
                let status = parse_i64(trim_spaces(arguments)).unwrap_or(0);
                console::write(b"LibraryOS: shell halted\r\n");
                self.last_status = status;
                return false;
            }
            b"exec" => {
                console::write(b"shell: process execution is not available\r\n");
                self.last_status = 126;
            }
            b"if" | b"then" | b"else" | b"elif" | b"fi" | b"for" | b"while" | b"until" | b"do"
            | b"done" | b"case" | b"esac" | b"select" | b"function" | b"{" | b"}" => {
                console::write(b"shell: multiline scripting is not supported\r\n");
                self.last_status = 2;
            }
            b"break" | b"continue" | b"return" | b"shift" | b"getopts" | b"mapfile"
            | b"readarray" | b"local" | b"caller" | b"trap" | b"shopt" | b"complete"
            | b"compgen" | b"bind" => {
                print_unsupported(name);
                self.last_status = 2;
            }
            b"mkdir" | b"rmdir" | b"rm" | b"touch" | b"cp" | b"mv" | b"ln" | b"chmod"
            | b"chown" | b"dd" | b"tee" => {
                console::write(b"shell: the boot filesystem is read-only\r\n");
                self.last_status = 1;
            }
            _ => {
                console::write(b"shell: command not found: ");
                console::write(name);
                console::write(b"\r\n");
                self.last_status = 127;
            }
        }
        true
    }

    fn execute_words<'a>(&mut self, words: impl Iterator<Item = &'a [u8]>) -> bool {
        let mut line = [0u8; MAX_LINE_LENGTH];
        let mut length = 0usize;
        for word in words {
            if length + word.len() + 1 >= MAX_LINE_LENGTH {
                self.last_status = 2;
                return false;
            }
            if length != 0 {
                line[length] = b' ';
                length += 1;
            }
            line[length..length + word.len()].copy_from_slice(word);
            length += word.len();
        }
        self.execute_line(&line[..length])
    }

    fn current_directory(&self) -> &[u8] {
        &self.current_directory[..self.current_directory_length]
    }

    fn set_current_directory(&mut self, path: &[u8]) {
        let previous = self.current_directory;
        let previous_length = self.current_directory_length;
        self.previous_directory = previous;
        self.previous_directory_length = previous_length;
        self.current_directory[..path.len()].copy_from_slice(path);
        self.current_directory_length = path.len();
        let _ = self.set_variable(b"OLDPWD", &previous[..previous_length], false);
        let _ = self.set_variable(b"PWD", path, false);
    }

    fn previous_directory(&self) -> &[u8] {
        &self.previous_directory[..self.previous_directory_length]
    }

    fn change_directory(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let path = if tokens.count == 0 {
            self.variable(b"HOME")
                .map_or(b"/".as_slice(), |variable| variable.value.as_slice())
        } else if tokens.count == 1 && tokens.word(0) == Some(b"-".as_slice()) {
            self.previous_directory()
        } else if tokens.count == 1 {
            tokens.word(0).unwrap_or(b"/")
        } else {
            console::write(b"cd: too many arguments\r\n");
            self.last_status = 2;
            return;
        };
        let Some((resolved, length)) = resolve_path(self, path) else {
            print_path_error(b"cd", path, b"No such file or directory");
            self.last_status = 1;
            return;
        };
        if !vfs::is_directory(&resolved[..length]) {
            print_path_error(b"cd", path, b"Not a directory");
            self.last_status = 1;
            return;
        }
        self.set_current_directory(&resolved[..length]);
        self.last_status = 0;
    }

    fn push_directory(&mut self, arguments: &[u8]) {
        if self.directory_count == MAX_DIRECTORIES {
            console::write(b"pushd: directory stack is full\r\n");
            self.last_status = 1;
            return;
        }
        let target = if trim_spaces(arguments).is_empty() {
            self.variable(b"HOME")
                .map_or(b"/".as_slice(), |variable| variable.value.as_slice())
        } else {
            trim_spaces(arguments)
        };
        let Some((resolved, length)) = resolve_path(self, target) else {
            self.last_status = 1;
            return;
        };
        if !vfs::is_directory(&resolved[..length]) {
            self.last_status = 1;
            return;
        }
        let index = self.directory_count;
        let current = self.current_directory;
        let current_length = self.current_directory_length;
        self.directories[index][..current_length].copy_from_slice(&current[..current_length]);
        self.directory_lengths[index] = current_length;
        self.directory_count += 1;
        self.set_current_directory(&resolved[..length]);
        self.print_directories();
        self.last_status = 0;
    }

    fn pop_directory(&mut self) {
        if self.directory_count == 0 {
            console::write(b"popd: directory stack is empty\r\n");
            self.last_status = 1;
            return;
        }
        self.directory_count -= 1;
        let index = self.directory_count;
        let path = self.directories[index];
        let length = self.directory_lengths[index];
        self.set_current_directory(&path[..length]);
        self.print_directories();
        self.last_status = 0;
    }

    fn print_directories(&mut self) {
        console::write(self.current_directory());
        for index in (0..self.directory_count).rev() {
            console::write(b" ");
            console::write(&self.directories[index][..self.directory_lengths[index]]);
        }
        console::write(b"\r\n");
        self.last_status = 0;
    }

    fn variable(&self, name: &[u8]) -> Option<&Variable> {
        self.variables[..self.variable_count]
            .iter()
            .find(|variable| {
                variable.name_length == name.len() && variable.name[..variable.name_length] == *name
            })
    }

    fn variable_mut(&mut self, name: &[u8]) -> Option<&mut Variable> {
        self.variables[..self.variable_count]
            .iter_mut()
            .find(|variable| {
                variable.name_length == name.len() && variable.name[..variable.name_length] == *name
            })
    }

    fn set_variable(&mut self, name: &[u8], value: &[u8], readonly: bool) -> bool {
        if !valid_name(name) {
            return false;
        }
        let Some(value) = StoredText::from_bytes(value) else {
            return false;
        };
        if let Some(variable) = self.variable_mut(name) {
            if variable.readonly {
                return false;
            }
            variable.value = value;
            variable.readonly |= readonly;
            return true;
        }
        if self.variable_count == MAX_VARIABLES {
            return false;
        }
        self.variables[self.variable_count] = Variable {
            name: [0; 32],
            name_length: name.len(),
            value,
            exported: false,
            readonly,
        };
        self.variables[self.variable_count].name[..name.len()].copy_from_slice(name);
        self.variable_count += 1;
        true
    }

    fn unset_variable(&mut self, name: &[u8]) -> bool {
        let Some(index) = self.variables[..self.variable_count]
            .iter()
            .position(|variable| variable.name[..variable.name_length] == *name)
        else {
            return false;
        };
        if self.variables[index].readonly {
            return false;
        }
        for next in index + 1..self.variable_count {
            self.variables[next - 1] = self.variables[next];
        }
        self.variable_count -= 1;
        true
    }

    fn print_or_set_variables(&mut self, arguments: &[u8], exported: bool, readonly: bool) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            self.print_variables();
            self.last_status = 0;
            return;
        }
        for word in tokens.words(0, tokens.count) {
            let word = if word.starts_with(b"-") {
                continue;
            } else {
                word
            };
            let (name, value) = match word.split_once(|&byte| byte == b'=') {
                Some((name, value)) => (name, Some(value)),
                None => (word, None),
            };
            if let Some(existing) = self.variable_mut(name) {
                if existing.readonly && value.is_some() {
                    self.last_status = 1;
                    return;
                }
                if let Some(value) = value {
                    if StoredText::from_bytes(value).is_none() {
                        self.last_status = 2;
                        return;
                    }
                    existing.value = StoredText::from_bytes(value).unwrap();
                }
                existing.exported |= exported;
                existing.readonly |= readonly;
            } else if let Some(value) = value {
                if !self.set_variable(name, value, readonly) {
                    self.last_status = 2;
                    return;
                }
                if exported {
                    if let Some(variable) = self.variable_mut(name) {
                        variable.exported = true;
                    }
                }
            } else {
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn unset_variables(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        for name in tokens.words(0, tokens.count) {
            if !self.unset_variable(name) {
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn print_variables(&self) {
        for variable in &self.variables[..self.variable_count] {
            console::write(&variable.name[..variable.name_length]);
            console::write(b"=");
            console::write(variable.value.as_slice());
            console::write(b"\r\n");
        }
    }

    fn print_environment(&self) {
        for variable in &self.variables[..self.variable_count] {
            if variable.exported {
                console::write(&variable.name[..variable.name_length]);
                console::write(b"=");
                console::write(variable.value.as_slice());
                console::write(b"\r\n");
            }
        }
    }

    fn print_environment_variable(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            self.print_environment();
            self.last_status = 0;
            return;
        }
        for name in tokens.words(0, tokens.count) {
            if let Some(variable) = self.variable(name).filter(|variable| variable.exported) {
                console::write(variable.value.as_slice());
                console::write(b"\r\n");
            } else {
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn print_or_set_alias(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            for alias in &self.aliases[..self.alias_count] {
                console::write(b"alias ");
                console::write(&alias.name[..alias.name_length]);
                console::write(b"='");
                console::write(alias.value.as_slice());
                console::write(b"'\r\n");
            }
            self.last_status = 0;
            return;
        }
        if tokens.count == 1 && !tokens.word(0).is_some_and(|word| word.contains(&b'=')) {
            let name = tokens.word(0).unwrap_or(b"");
            let Some(alias) = self.alias(name) else {
                self.last_status = 1;
                return;
            };
            console::write(b"alias ");
            console::write(name);
            console::write(b"='");
            console::write(alias.value.as_slice());
            console::write(b"'\r\n");
            self.last_status = 0;
            return;
        }
        for word in tokens.words(0, tokens.count) {
            let Some((name, value)) = word.split_once(|&byte| byte == b'=') else {
                console::write(b"alias: expected name=value\r\n");
                self.last_status = 2;
                return;
            };
            if !valid_name(name) || StoredText::from_bytes(value).is_none() {
                self.last_status = 2;
                return;
            }
            if let Some(alias) = self.aliases[..self.alias_count]
                .iter_mut()
                .find(|alias| alias.name[..alias.name_length] == *name)
            {
                alias.value = StoredText::from_bytes(value).unwrap();
            } else if self.alias_count < MAX_ALIASES {
                let index = self.alias_count;
                self.aliases[index].name[..name.len()].copy_from_slice(name);
                self.aliases[index].name_length = name.len();
                self.aliases[index].value = StoredText::from_bytes(value).unwrap();
                self.alias_count += 1;
            } else {
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn alias(&self, name: &[u8]) -> Option<Alias> {
        self.aliases[..self.alias_count]
            .iter()
            .find(|alias| alias.name[..alias.name_length] == *name)
            .copied()
    }

    fn remove_alias(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            console::write(b"unalias: missing name\r\n");
            self.last_status = 2;
            return;
        }
        if tokens.word(0) == Some(b"-a".as_slice()) {
            self.alias_count = 0;
            self.last_status = 0;
            return;
        }
        for name in tokens.words(0, tokens.count) {
            let Some(index) = self.aliases[..self.alias_count]
                .iter()
                .position(|alias| alias.name[..alias.name_length] == *name)
            else {
                self.last_status = 1;
                return;
            };
            for next in index + 1..self.alias_count {
                self.aliases[next - 1] = self.aliases[next];
            }
            self.alias_count -= 1;
        }
        self.last_status = 0;
    }

    fn remember_history(&mut self, line: &[u8]) {
        if line.is_empty() {
            return;
        }
        let index = if self.history_count < MAX_HISTORY {
            let index = self.history_count;
            self.history_count += 1;
            index
        } else {
            let index = self.history_next;
            self.history_next = (self.history_next + 1) % MAX_HISTORY;
            index
        };
        self.history[index][..line.len()].copy_from_slice(line);
        self.history_lengths[index] = line.len();
        self.history_position = self.history_count;
    }

    fn print_history_command(&mut self, arguments: &[u8]) {
        if trim_spaces(arguments) == b"-c" {
            self.history_count = 0;
            self.history_next = 0;
            self.history_position = 0;
            self.history_draft_length = 0;
            self.last_status = 0;
            return;
        }
        if !trim_spaces(arguments).is_empty() {
            console::write(b"history: only -c is supported\r\n");
            self.last_status = 2;
            return;
        }
        self.print_history();
        self.last_status = 0;
    }

    fn print_history(&self) {
        let start = if self.history_count == MAX_HISTORY {
            self.history_next
        } else {
            0
        };
        for offset in 0..self.history_count {
            let index = (start + offset) % MAX_HISTORY;
            console::write_number((offset + 1) as u64);
            console::write(b"  ");
            console::write(&self.history[index][..self.history_lengths[index]]);
            console::write(b"\r\n");
        }
    }

    fn print_type(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        self.print_type_name(tokens.word(0));
    }

    fn print_type_name(&mut self, name: Option<&[u8]>) {
        let Some(name) = name else {
            console::write(b"type: missing name\r\n");
            self.last_status = 2;
            return;
        };
        console::write(name);
        if self.alias(name).is_some() {
            console::write(b" is aliased\r\n");
        } else if is_builtin(name) {
            console::write(b" is a shell builtin\r\n");
        } else {
            console::write(b" is not a command\r\n");
            self.last_status = 1;
            return;
        }
        self.last_status = 0;
    }

    fn execute_command_builtin(&mut self, arguments: &[u8]) -> bool {
        let tokens = tokenize(arguments);
        if tokens.word(0) == Some(b"-v".as_slice()) {
            let Some(name) = tokens.word(1) else {
                console::write(b"command: missing name\r\n");
                self.last_status = 2;
                return true;
            };
            if self.alias(name).is_some() || is_builtin(name) {
                console::write(name);
                console::write(b"\r\n");
                self.last_status = 0;
            } else {
                console::write(b"command: ");
                console::write(name);
                console::write(b": not found\r\n");
                self.last_status = 127;
            }
            return true;
        }
        if tokens.word(0) == Some(b"-V".as_slice()) {
            self.print_type_name(tokens.word(1));
            return true;
        }
        self.execute_words(tokens.words(0, tokens.count))
    }

    fn print_printf(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut index = 0usize;
        let mut variable = None;
        if tokens.word(0) == Some(b"-v".as_slice()) {
            variable = tokens.word(1);
            index = 2;
        }
        let Some(format) = tokens.word(index) else {
            console::write(b"printf: missing format\r\n");
            self.last_status = 2;
            return;
        };
        let Some((output, length)) = format_printf(self, &tokens, index + 1, format) else {
            console::write(b"printf: output too long\r\n");
            self.last_status = 2;
            return;
        };
        if let Some(name) = variable {
            if !self.set_variable(name, &output[..length], false) {
                console::write(b"printf: cannot assign variable\r\n");
                self.last_status = 1;
                return;
            }
        } else {
            console::write(&output[..length]);
        }
        self.last_status = 0;
    }

    fn source_file(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let Some(path) = tokens.word(0) else {
            console::write(b"source: missing file\r\n");
            self.last_status = 2;
            return;
        };
        if self.script_depth == 8 {
            console::write(b"source: nesting is too deep\r\n");
            self.last_status = 1;
            return;
        }
        let Some((resolved, length)) = resolve_path(self, path) else {
            print_path_error(b"source", path, b"No such file or directory");
            self.last_status = 1;
            return;
        };
        let Some(data) = vfs::lookup(&resolved[..length]) else {
            print_path_error(b"source", path, b"No such file or directory");
            self.last_status = 1;
            return;
        };
        if is_binary(data) {
            console::write(b"source: binary file\r\n");
            self.last_status = 1;
            return;
        }
        self.script_depth += 1;
        self.last_status = 0;
        for line in data.split(|&byte| byte == b'\n') {
            if !self.execute_line(trim_spaces(line)) {
                self.script_depth -= 1;
                return;
            }
        }
        self.script_depth -= 1;
    }

    fn read_variable(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            if word == b"-r" {
                index += 1;
            } else if word == b"-p" {
                if let Some(prompt) = tokens.word(index + 1) {
                    console::write(prompt);
                }
                index += 2;
            } else {
                break;
            }
        }
        let Some(name) = tokens.word(index) else {
            console::write(b"read: missing variable\r\n");
            self.last_status = 2;
            return;
        };
        let mut input = keyboard::Keyboard::new();
        if self.uefi_input.is_none() {
            input.init();
        }
        let mut value = [0u8; MAX_LINE_LENGTH];
        let mut length = 0usize;
        loop {
            let byte = if let Some(protocol) = self.uefi_input {
                input
                    .poll_uefi(protocol.as_ptr())
                    .or_else(console::serial_read_byte)
            } else {
                input.poll().or_else(console::serial_read_byte)
            };
            let Some(byte) = byte else {
                unsafe { x86_64::pause() };
                continue;
            };
            match byte {
                b'\r' | b'\n' => {
                    console::write(b"\r\n");
                    break;
                }
                3 => {
                    console::write(b"^C\r\n");
                    self.last_status = 130;
                    return;
                }
                8 | 127 => {
                    if length != 0 {
                        length -= 1;
                        console::write(b"\x08 \x08");
                    }
                }
                32..=126 if length < MAX_LINE_LENGTH => {
                    value[length] = byte;
                    length += 1;
                    console::write(&[byte]);
                }
                _ => {}
            }
        }
        if self.set_variable(name, &value[..length], false) {
            self.last_status = 0;
        } else {
            self.last_status = 1;
        }
    }

    fn assign_number(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let Some(assignment) = tokens.word(0) else {
            console::write(b"let: missing assignment\r\n");
            self.last_status = 2;
            return;
        };
        let Some((name, value)) = assignment.split_once(|&byte| byte == b'=') else {
            console::write(b"let: expected name=value\r\n");
            self.last_status = 2;
            return;
        };
        if parse_i64(value).is_none() || !self.set_variable(name, value, false) {
            self.last_status = 1;
        } else {
            self.last_status = 0;
        }
    }

    fn change_umask(&mut self, arguments: &[u8]) {
        let value = trim_spaces(arguments);
        if value.is_empty() {
            let mut digits = [b'0'; 4];
            let mut mask = self.umask as u32;
            for digit in digits.iter_mut().rev() {
                *digit = b'0' + (mask & 7) as u8;
                mask >>= 3;
            }
            console::write(&digits);
            console::write(b"\r\n");
            self.last_status = 0;
        } else if let Some(mask) = parse_octal(value).filter(|mask| *mask <= 0o777) {
            self.umask = mask as u16;
            self.last_status = 0;
        } else {
            console::write(b"umask: invalid mask\r\n");
            self.last_status = 2;
        }
    }
}

fn print_help() {
    console::write(
        b"LibraryOS shell commands:\r\n\
  help                 Show this help\r\n\
  echo [-n] [text]     Print text\r\n\
  printf [-v N] FMT    Format text and optionally assign a variable\r\n\
  : / true / false     Return success or failure\r\n\
  test EXPR / [ EXPR ] Test strings, integers, files and directories\r\n\
  pwd / cd / pushd / popd / dirs\r\n\
  ls [path]            List the read-only VFS\r\n\
  cat / head / tail / wc / grep\r\n\
  uname [-a|-s|-r|-m]  Print system information\r\n\
  date                 Print the CMOS RTC date and time\r\n\
  whoami               Print root\r\n\
  free [-b|-k|-m]      Print physical memory usage\r\n\
  export / readonly / declare / typeset / unset / set / env / printenv\r\n\
  alias / unalias / history / type / command\r\n\
  eval / source / read / let / printf -v\r\n\
  umask / ulimit / times / hash\r\n\
  time                 Run a builtin; timing is unavailable\r\n\
  install              Open the volume/disk installation interface\r\n\
  run-init             Leave live mode and execute /init in kernel mode\r\n\
  clear                Clear the console\r\n\
  exit [status]        Halt the kernel; logout is an alias\r\n\
\r\n\
No jobs, external processes, pipelines, writable files, or multiline Bash scripts.\r\n",
    );
}

fn print_echo(shell: &Shell, arguments: &[u8]) {
    let tokens = tokenize(arguments);
    let mut start = 0usize;
    let mut no_newline = false;
    let mut escapes = false;
    while let Some(word) = tokens.word(start) {
        if word == b"--" {
            start += 1;
            break;
        }
        if word.len() < 2 || word[0] != b'-' {
            break;
        }
        let mut valid = true;
        for option in &word[1..] {
            match option {
                b'n' => no_newline = true,
                b'e' => escapes = true,
                _ => valid = false,
            }
        }
        if !valid {
            break;
        }
        start += 1;
    }
    let mut text = [0u8; MAX_LINE_LENGTH];
    let mut text_length = 0usize;
    for (offset, word) in tokens.words(start, tokens.count).enumerate() {
        if offset != 0 && !append_byte(&mut text, &mut text_length, b' ') {
            break;
        }
        if !append_bytes(&mut text, &mut text_length, word) {
            break;
        }
    }
    let mut expanded = [0u8; MAX_LINE_LENGTH];
    let length = expand_variables(shell, &text[..text_length], &mut expanded);
    if escapes {
        write_escaped(&expanded[..length]);
    } else {
        console::write(&expanded[..length]);
    }
    if !no_newline {
        console::write(b"\r\n");
    }
}

fn print_uname(arguments: &[u8]) -> bool {
    let Some(value) = uname_value(arguments) else {
        console::write(b"uname: invalid option\r\n");
        return false;
    };
    console::write(value);
    console::write(b"\r\n");
    true
}

fn uname_value(arguments: &[u8]) -> Option<&'static [u8]> {
    match trim_spaces(arguments) {
        b"" | b"-s" => Some(OS_NAME),
        b"-r" => Some(OS_VERSION),
        b"-m" => Some(ARCH_NAME),
        b"-a" => Some(UNAME_ALL),
        _ => None,
    }
}

fn print_date(arguments: &[u8]) -> bool {
    match trim_spaces(arguments) {
        b"" => {}
        b"--help" => {
            console::write(b"date: print the CMOS RTC date as YYYY-MM-DD HH:MM:SS\r\n");
            return true;
        }
        _ => {
            console::write(b"date: options and formats are not supported\r\n");
            return false;
        }
    }
    let Some(value) = rtc::read() else {
        console::write(b"date: CMOS RTC is unavailable\r\n");
        return false;
    };
    write_padded_number(value.year.into(), 4);
    console::write(b"-");
    write_padded_number(value.month.into(), 2);
    console::write(b"-");
    write_padded_number(value.day.into(), 2);
    console::write(b" ");
    write_padded_number(value.hour.into(), 2);
    console::write(b":");
    write_padded_number(value.minute.into(), 2);
    console::write(b":");
    write_padded_number(value.second.into(), 2);
    console::write(b"\r\n");
    true
}

fn write_padded_number(value: u64, width: usize) {
    let mut digits = [b'0'; 4];
    let mut remaining = value;
    for digit in digits.iter_mut().rev() {
        *digit = b'0' + (remaining % 10) as u8;
        remaining /= 10;
    }
    console::write(&digits[4 - width..]);
}

fn print_listing(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let path = tokens.word(0).unwrap_or(shell.current_directory());
    let Some((resolved, length)) = resolve_path(shell, path) else {
        print_path_error(b"ls", path, b"No such file or directory");
        return false;
    };
    let path = &resolved[..length];
    if vfs::lookup(path).is_some() {
        console::write(path);
        console::write(b"\r\n");
        return true;
    }
    let Some((entries, count)) = vfs::directory_entries(path) else {
        print_path_error(b"ls", path, b"No such file or directory");
        return false;
    };
    for entry in &entries[..count] {
        console::write(&entry.name[..entry.name_length]);
        if entry.directory {
            console::write(b"/");
        }
        console::write(b"\r\n");
    }
    true
}

fn print_cat(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count == 0 {
        console::write(b"cat: missing file operand\r\n");
        return false;
    }
    for path in tokens.words(0, tokens.count) {
        let Some((resolved, length)) = resolve_path(shell, path) else {
            print_path_error(b"cat", path, b"No such file or directory");
            return false;
        };
        let path = &resolved[..length];
        if vfs::is_directory(path) {
            print_path_error(b"cat", path, b"Is a directory");
            return false;
        }
        let Some(data) = vfs::lookup(path) else {
            print_path_error(b"cat", path, b"No such file or directory");
            return false;
        };
        if is_binary(data) {
            print_path_error(b"cat", path, b"binary file");
            return false;
        }
        print_lines(data);
    }
    true
}

fn print_head(shell: &Shell, arguments: &[u8]) -> bool {
    print_head_or_tail(shell, arguments, true)
}

fn print_tail(shell: &Shell, arguments: &[u8]) -> bool {
    print_head_or_tail(shell, arguments, false)
}

fn print_head_or_tail(shell: &Shell, arguments: &[u8], head: bool) -> bool {
    let command = if head {
        b"head".as_slice()
    } else {
        b"tail".as_slice()
    };
    let tokens = tokenize(arguments);
    let mut count = 10usize;
    let mut index = 0usize;
    if tokens.word(0) == Some(b"-n".as_slice()) {
        let Some(parsed) = tokens.word(1).and_then(parse_usize) else {
            console::write(command);
            console::write(b": invalid line count\r\n");
            return false;
        };
        count = parsed;
        index = 2;
    }
    let Some(path) = tokens.word(index) else {
        console::write(command);
        console::write(b": missing file\r\n");
        return false;
    };
    let Some((resolved, length)) = resolve_path(shell, path) else {
        print_path_error(command, path, b"No such file or directory");
        return false;
    };
    let Some(data) = vfs::lookup(&resolved[..length]) else {
        print_path_error(command, path, b"No such file or directory");
        return false;
    };
    if is_binary(data) {
        print_path_error(command, path, b"binary file");
        return false;
    }
    let line_count = if data.is_empty() {
        0
    } else {
        data.split(|&byte| byte == b'\n').count() - usize::from(data.last() == Some(&b'\n'))
    };
    let start = if head {
        0
    } else {
        line_count.saturating_sub(count)
    };
    let end = if head {
        line_count.min(count)
    } else {
        line_count
    };
    for line in data
        .split(|&byte| byte == b'\n')
        .take(line_count)
        .enumerate()
        .skip(start)
        .take(end.saturating_sub(start))
    {
        console::write(line.1.strip_suffix(b"\r").unwrap_or(line.1));
        console::write(b"\r\n");
    }
    true
}

fn print_wc(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let mut show_lines = false;
    let mut show_words = false;
    let mut show_bytes = false;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word.starts_with(b"-") && word.len() > 1 {
            for option in &word[1..] {
                match option {
                    b'l' => show_lines = true,
                    b'w' => show_words = true,
                    b'c' => show_bytes = true,
                    _ => {
                        console::write(b"wc: invalid option\r\n");
                        return false;
                    }
                }
            }
            index += 1;
        } else {
            break;
        }
    }
    if !show_lines && !show_words && !show_bytes {
        show_lines = true;
        show_words = true;
        show_bytes = true;
    }
    let Some(path) = tokens.word(index) else {
        console::write(b"wc: missing file\r\n");
        return false;
    };
    let Some((resolved, length)) = resolve_path(shell, path) else {
        print_path_error(b"wc", path, b"No such file or directory");
        return false;
    };
    let Some(data) = vfs::lookup(&resolved[..length]) else {
        print_path_error(b"wc", path, b"No such file or directory");
        return false;
    };
    let lines = data.iter().filter(|&&byte| byte == b'\n').count()
        + usize::from(!data.is_empty() && data.last() != Some(&b'\n'));
    let words = data
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|word| !word.is_empty())
        .count();
    if show_lines {
        console::write_number(lines as u64);
        console::write(b" ");
    }
    if show_words {
        console::write_number(words as u64);
        console::write(b" ");
    }
    if show_bytes {
        console::write_number(data.len() as u64);
        console::write(b" ");
    }
    console::write(path);
    console::write(b"\r\n");
    true
}

fn print_grep(shell: &Shell, arguments: &[u8]) -> i64 {
    let tokens = tokenize(arguments);
    let mut ignore_case = false;
    let mut show_numbers = false;
    let mut invert = false;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word.starts_with(b"-") && word.len() > 1 {
            for option in &word[1..] {
                match option {
                    b'i' => ignore_case = true,
                    b'n' => show_numbers = true,
                    b'v' => invert = true,
                    _ => {
                        console::write(b"grep: invalid option\r\n");
                        return 2;
                    }
                }
            }
            index += 1;
        } else {
            break;
        }
    }
    let Some(pattern) = tokens.word(index) else {
        console::write(b"grep: missing pattern\r\n");
        return 2;
    };
    index += 1;
    let path = tokens.word(index).unwrap_or(b"/etc/os-release");
    let Some((resolved, length)) = resolve_path(shell, path) else {
        print_path_error(b"grep", path, b"No such file or directory");
        return 2;
    };
    let Some(data) = vfs::lookup(&resolved[..length]) else {
        print_path_error(b"grep", path, b"No such file or directory");
        return 2;
    };
    if is_binary(data) {
        print_path_error(b"grep", path, b"binary file");
        return 2;
    }
    let line_count = if data.is_empty() {
        0
    } else {
        data.split(|&byte| byte == b'\n').count() - usize::from(data.last() == Some(&b'\n'))
    };
    let mut found = false;
    for (index, line) in data
        .split(|&byte| byte == b'\n')
        .take(line_count)
        .enumerate()
    {
        let matched = contains_ascii_case(line, pattern, ignore_case);
        if matched != invert {
            found = true;
            if show_numbers {
                console::write_number((index + 1) as u64);
                console::write(b":");
            }
            console::write(line.strip_suffix(b"\r").unwrap_or(line));
            console::write(b"\r\n");
        }
    }
    i64::from(!found)
}

fn print_free(arguments: &[u8]) -> bool {
    let Some((divisor, unit)) = memory_unit(arguments) else {
        console::write(b"free: invalid option\r\n");
        return false;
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
    true
}

fn memory_unit(arguments: &[u8]) -> Option<(u64, &'static [u8])> {
    match trim_spaces(arguments) {
        b"" | b"-k" => Some((1024, b"KiB".as_slice())),
        b"-m" => Some((1024 * 1024, b"MiB".as_slice())),
        b"-b" => Some((1, b"B".as_slice())),
        _ => None,
    }
}

fn print_ulimit(arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count > 1 {
        console::write(b"ulimit: changing limits is not supported\r\n");
        return false;
    }
    let option = tokens.word(0).unwrap_or(b"".as_slice());
    match option {
        b"" => console::write(b"unlimited\r\n"),
        b"-a" => console::write(
            b"core file size          (blocks, -c) unlimited\r\n\
data seg size           (kbytes, -d) unlimited\r\n\
open files                      (-n) 64\r\n\
stack size              (kbytes, -s) 8192\r\n\
cpu time               (seconds, -t) unlimited\r\n\
max user processes              (-u) 1\r\n\
virtual memory          (kbytes, -v) unlimited\r\n",
        ),
        b"-n" => console::write(b"64\r\n"),
        b"-u" => console::write(b"1\r\n"),
        b"-s" => console::write(b"8192\r\n"),
        b"-c" | b"-d" | b"-t" | b"-v" => console::write(b"unlimited\r\n"),
        _ => {
            console::write(b"ulimit: invalid option\r\n");
            return false;
        }
    }
    true
}

fn print_hash(arguments: &[u8]) -> i64 {
    match trim_spaces(arguments) {
        b"" | b"-r" => 0,
        _ => {
            console::write(b"hash: external command lookup is not available\r\n");
            2
        }
    }
}

fn print_unsupported(name: &[u8]) {
    console::write(b"shell: ");
    console::write(name);
    console::write(b": not available in the minimal shell\r\n");
}

fn resolve_path(shell: &Shell, path: &[u8]) -> Option<([u8; MAX_LINE_LENGTH], usize)> {
    if path.starts_with(b"/") {
        return vfs::canonicalize(path);
    }
    let cwd = shell.current_directory();
    if cwd.len() + 1 + path.len() >= MAX_LINE_LENGTH {
        return None;
    }
    let mut joined = [0u8; MAX_LINE_LENGTH];
    joined[..cwd.len()].copy_from_slice(cwd);
    let mut length = cwd.len();
    if length == 0 || joined[length - 1] != b'/' {
        joined[length] = b'/';
        length += 1;
    }
    joined[length..length + path.len()].copy_from_slice(path);
    length += path.len();
    vfs::canonicalize(&joined[..length])
}

fn test_expression(shell: &Shell, expression: &[u8]) -> bool {
    let tokens = tokenize(expression);
    test_tokens(shell, &tokens, tokens.count)
}

fn test_tokens(shell: &Shell, tokens: &TokenList, end: usize) -> bool {
    let mut words = [b"".as_slice(); MAX_WORDS];
    let mut count = 0usize;
    for word in tokens.words(0, end) {
        words[count] = word;
        count += 1;
    }
    test_words(shell, &words[..count])
}

fn test_words(shell: &Shell, words: &[&[u8]]) -> bool {
    if words.is_empty() {
        return false;
    }
    if words[0] == b"!" {
        return words.len() > 1 && !test_words(shell, &words[1..]);
    }
    if words.len() == 1 {
        return !words[0].is_empty();
    }
    if words.len() == 2 {
        return match words[0] {
            b"-z" => words[1].is_empty(),
            b"-n" => !words[1].is_empty(),
            b"-e" | b"-f" | b"-d" | b"-s" => {
                let Some((path, length)) = resolve_path(shell, words[1]) else {
                    return false;
                };
                let path = &path[..length];
                match words[0] {
                    b"-e" => vfs::lookup(path).is_some() || vfs::is_directory(path),
                    b"-f" => vfs::lookup(path).is_some(),
                    b"-d" => vfs::is_directory(path),
                    b"-s" => vfs::lookup(path).is_some_and(|data| !data.is_empty()),
                    _ => false,
                }
            }
            _ => false,
        };
    }
    if words.len() != 3 {
        return false;
    }
    match words[1] {
        b"=" | b"==" => words[0] == words[2],
        b"!=" => words[0] != words[2],
        b"-eq" | b"-ne" | b"-lt" | b"-le" | b"-gt" | b"-ge" => {
            let (Some(left), Some(right)) = (parse_i64(words[0]), parse_i64(words[2])) else {
                return false;
            };
            match words[1] {
                b"-eq" => left == right,
                b"-ne" => left != right,
                b"-lt" => left < right,
                b"-le" => left <= right,
                b"-gt" => left > right,
                b"-ge" => left >= right,
                _ => false,
            }
        }
        _ => false,
    }
}

fn format_printf(
    shell: &Shell,
    tokens: &TokenList,
    first_argument: usize,
    format: &[u8],
) -> Option<([u8; MAX_LINE_LENGTH], usize)> {
    let mut output = [0u8; MAX_LINE_LENGTH];
    let mut length = 0usize;
    let mut argument = first_argument;
    let mut index = 0usize;
    while index < format.len() {
        let byte = format[index];
        if byte == b'\\' && index + 1 < format.len() {
            index += 1;
            let escaped = match format[index] {
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'\\' => b'\\',
                other => other,
            };
            if !append_byte(&mut output, &mut length, escaped) {
                return None;
            }
        } else if byte == b'%' && index + 1 < format.len() {
            index += 1;
            if format[index] == b's' {
                let mut expanded = [0u8; MAX_LINE_LENGTH];
                let expanded_length =
                    expand_variables(shell, tokens.word(argument).unwrap_or(b""), &mut expanded);
                argument += 1;
                if !append_bytes(&mut output, &mut length, &expanded[..expanded_length]) {
                    return None;
                }
                index += 1;
                continue;
            }
            let mut number = [0u8; 32];
            let text = match format[index] {
                b'%' => b"%".as_slice(),
                b'd' | b'i' | b'u' | b'x' => {
                    let mut expanded = [0u8; MAX_LINE_LENGTH];
                    let expanded_length = expand_variables(
                        shell,
                        tokens.word(argument).unwrap_or(b""),
                        &mut expanded,
                    );
                    let value = parse_i64(&expanded[..expanded_length]).unwrap_or(0);
                    argument += 1;
                    let text_length = match format[index] {
                        b'x' => format_hex(value as u64, &mut number),
                        b'u' => format_unsigned(value as u64, &mut number),
                        _ => format_decimal(value, &mut number),
                    };
                    &number[..text_length]
                }
                _ => return None,
            };
            if !append_bytes(&mut output, &mut length, text) {
                return None;
            }
        } else if !append_byte(&mut output, &mut length, byte) {
            return None;
        }
        index += 1;
    }
    Some((output, length))
}

fn expand_variables(shell: &Shell, input: &[u8], output: &mut [u8; MAX_LINE_LENGTH]) -> usize {
    let mut length = 0usize;
    let mut index = 0usize;
    while index < input.len() {
        if input[index] != b'$' || index + 1 == input.len() {
            if !append_byte(output, &mut length, input[index]) {
                break;
            }
            index += 1;
            continue;
        }
        let marker = input[index + 1];
        index += 1;
        if marker == b'?' {
            let mut number = [0u8; 32];
            let number_length = format_decimal(shell.last_status, &mut number);
            if !append_bytes(output, &mut length, &number[..number_length]) {
                break;
            }
            index += 1;
            continue;
        }
        let braced = input[index] == b'{';
        if braced {
            index += 1;
        }
        let start = index;
        while index < input.len() && (input[index].is_ascii_alphanumeric() || input[index] == b'_')
        {
            index += 1;
        }
        let name = &input[start..index];
        if braced && input.get(index) == Some(&b'}') {
            index += 1;
        }
        let value = if name.is_empty() {
            if !braced && marker == b'$' {
                index += 1;
                b"1".as_slice()
            } else {
                b"".as_slice()
            }
        } else {
            shell
                .variable(name)
                .map_or(b"".as_slice(), |variable| variable.value.as_slice())
        };
        if !append_bytes(output, &mut length, value) {
            break;
        }
    }
    length
}

fn append_bytes(output: &mut [u8], length: &mut usize, bytes: &[u8]) -> bool {
    if *length + bytes.len() > output.len() {
        return false;
    }
    output[*length..*length + bytes.len()].copy_from_slice(bytes);
    *length += bytes.len();
    true
}

fn append_byte(output: &mut [u8], length: &mut usize, byte: u8) -> bool {
    append_bytes(output, length, &[byte])
}

fn write_escaped(bytes: &[u8]) {
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 1 < bytes.len() {
            index += 1;
            let byte = match bytes[index] {
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                other => other,
            };
            console::write(&[byte]);
        } else {
            console::write(&bytes[index..index + 1]);
        }
        index += 1;
    }
}

fn print_lines(data: &[u8]) {
    if data.is_empty() {
        return;
    }
    let text = data.strip_suffix(b"\n").unwrap_or(data);
    for line in text.split(|&byte| byte == b'\n') {
        console::write(line.strip_suffix(b"\r").unwrap_or(line));
        console::write(b"\r\n");
    }
}

fn is_binary(data: &[u8]) -> bool {
    data.iter()
        .any(|byte| *byte == 0 || (*byte < 9 && !matches!(*byte, b'\n' | b'\r' | b'\t')))
}

fn contains_ascii_case(haystack: &[u8], needle: &[u8], ignore_case: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|window| {
        window.iter().zip(needle).all(|(left, right)| {
            if ignore_case {
                left.eq_ignore_ascii_case(right)
            } else {
                left == right
            }
        })
    })
}

fn print_path_error(command: &[u8], path: &[u8], message: &[u8]) {
    console::write(command);
    console::write(b": ");
    console::write(path);
    console::write(b": ");
    console::write(message);
    console::write(b"\r\n");
}

fn contains_pipeline(line: &[u8]) -> bool {
    let mut quote = 0u8;
    let mut escaped = false;
    for &byte in line {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if quote != b'\'' => escaped = true,
            b'\'' | b'"' if quote == 0 => quote = byte,
            byte if byte == quote => quote = 0,
            b'|' if quote == 0 => return true,
            _ => {}
        }
    }
    false
}

fn split_command(line: &[u8]) -> (&[u8], &[u8]) {
    let line = trim_spaces(line);
    let separator = line
        .iter()
        .position(|byte| *byte == b' ' || *byte == b'\t')
        .unwrap_or(line.len());
    (&line[..separator], trim_spaces(&line[separator..]))
}

fn trim_spaces(mut bytes: &[u8]) -> &[u8] {
    while bytes
        .first()
        .is_some_and(|byte| *byte == b' ' || *byte == b'\t')
    {
        bytes = &bytes[1..];
    }
    while bytes
        .last()
        .is_some_and(|byte| *byte == b' ' || *byte == b'\t')
    {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn valid_name(name: &[u8]) -> bool {
    name.first()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        && name
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        && name.len() <= 32
}

fn parse_i64(bytes: &[u8]) -> Option<i64> {
    let (negative, digits) = match bytes.first() {
        Some(b'-') => (true, &bytes[1..]),
        Some(b'+') => (false, &bytes[1..]),
        _ => (false, bytes),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value = 0i64;
    for &byte in digits {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
    }
    Some(if negative { -value } else { value })
}

fn parse_usize(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0usize;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(usize::from(byte - b'0'))?;
    }
    Some(value)
}

fn parse_octal(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &byte in bytes {
        if !(b'0'..=b'7').contains(&byte) {
            return None;
        }
        value = value.checked_mul(8)?.checked_add(u64::from(byte - b'0'))?;
    }
    Some(value)
}

fn format_decimal(value: i64, output: &mut [u8; 32]) -> usize {
    let negative = value < 0;
    let mut number = value.unsigned_abs();
    let mut temporary = [0u8; 32];
    let mut length = 0usize;
    loop {
        temporary[length] = b'0' + (number % 10) as u8;
        length += 1;
        number /= 10;
        if number == 0 {
            break;
        }
    }
    let mut index = usize::from(negative);
    if negative {
        output[0] = b'-';
    }
    for digit in temporary[..length].iter().rev() {
        output[index] = *digit;
        index += 1;
    }
    index
}

fn format_unsigned(value: u64, output: &mut [u8; 32]) -> usize {
    let mut number = value;
    let mut temporary = [0u8; 32];
    let mut length = 0usize;
    loop {
        temporary[length] = b'0' + (number % 10) as u8;
        length += 1;
        number /= 10;
        if number == 0 {
            break;
        }
    }
    for index in 0..length {
        output[index] = temporary[length - 1 - index];
    }
    length
}

fn format_hex(mut value: u64, output: &mut [u8; 32]) -> usize {
    let mut temporary = [0u8; 32];
    let mut length = 0usize;
    loop {
        temporary[length] = b"0123456789abcdef"[(value & 0xf) as usize];
        length += 1;
        value >>= 4;
        if value == 0 {
            break;
        }
    }
    for index in 0..length {
        output[index] = temporary[length - 1 - index];
    }
    length
}

struct TokenList {
    bytes: [[u8; MAX_WORD_LENGTH]; MAX_WORDS],
    lengths: [usize; MAX_WORDS],
    count: usize,
    invalid: bool,
}

impl TokenList {
    fn word(&self, index: usize) -> Option<&[u8]> {
        if index < self.count {
            Some(&self.bytes[index][..self.lengths[index]])
        } else {
            None
        }
    }

    fn words(&self, start: usize, end: usize) -> impl Iterator<Item = &[u8]> + '_ {
        let end = end.min(self.count).max(start);
        (start..end).map(move |index| &self.bytes[index][..self.lengths[index]])
    }
}

fn tokenize(line: &[u8]) -> TokenList {
    let mut tokens = TokenList {
        bytes: [[0; MAX_WORD_LENGTH]; MAX_WORDS],
        lengths: [0; MAX_WORDS],
        count: 0,
        invalid: false,
    };
    let mut quote = 0u8;
    let mut escaped = false;
    let mut started = false;
    for &byte in line {
        if escaped {
            if !push_token_byte(&mut tokens, byte) {
                break;
            }
            started = true;
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if quote != b'\'' => escaped = true,
            b'\'' | b'"' if quote == 0 => {
                quote = byte;
                started = true;
            }
            byte if byte == quote => {
                quote = 0;
                started = true;
            }
            b' ' | b'\t' if quote == 0 => {
                if started {
                    tokens.count += 1;
                    started = false;
                }
            }
            _ => {
                if !push_token_byte(&mut tokens, byte) {
                    break;
                }
                started = true;
            }
        }
    }
    if started && tokens.count < MAX_WORDS {
        tokens.count += 1;
    }
    tokens.invalid |= quote != 0 || escaped;
    tokens
}

fn push_token_byte(tokens: &mut TokenList, byte: u8) -> bool {
    if tokens.count == MAX_WORDS {
        tokens.invalid = true;
        return false;
    }
    let length = tokens.lengths[tokens.count];
    if length == MAX_WORD_LENGTH {
        tokens.invalid = true;
        return false;
    }
    tokens.bytes[tokens.count][length] = byte;
    tokens.lengths[tokens.count] += 1;
    true
}

fn is_builtin(name: &[u8]) -> bool {
    matches!(
        name,
        b"help"
            | b":"
            | b"true"
            | b"false"
            | b"echo"
            | b"printf"
            | b"pwd"
            | b"cd"
            | b"pushd"
            | b"popd"
            | b"dirs"
            | b"ls"
            | b"cat"
            | b"head"
            | b"tail"
            | b"wc"
            | b"grep"
            | b"test"
            | b"["
            | b"uname"
            | b"date"
            | b"whoami"
            | b"free"
            | b"clear"
            | b"export"
            | b"readonly"
            | b"declare"
            | b"typeset"
            | b"unset"
            | b"set"
            | b"env"
            | b"printenv"
            | b"alias"
            | b"unalias"
            | b"history"
            | b"type"
            | b"command"
            | b"eval"
            | b"."
            | b"source"
            | b"read"
            | b"let"
            | b"umask"
            | b"ulimit"
            | b"times"
            | b"time"
            | b"hash"
            | b"install"
            | b"run-init"
            | b"jobs"
            | b"fg"
            | b"bg"
            | b"wait"
            | b"disown"
            | b"suspend"
            | b"kill"
            | b"exit"
            | b"logout"
            | b"exec"
            | b"if"
            | b"then"
            | b"else"
            | b"elif"
            | b"fi"
            | b"for"
            | b"while"
            | b"until"
            | b"do"
            | b"done"
            | b"case"
            | b"esac"
            | b"select"
            | b"function"
            | b"{"
            | b"}"
            | b"break"
            | b"continue"
            | b"return"
            | b"shift"
            | b"getopts"
            | b"mapfile"
            | b"readarray"
            | b"local"
            | b"caller"
            | b"trap"
            | b"shopt"
            | b"complete"
            | b"compgen"
            | b"bind"
            | b"mkdir"
            | b"rmdir"
            | b"rm"
            | b"touch"
            | b"cp"
            | b"mv"
            | b"ln"
            | b"chmod"
            | b"chown"
            | b"dd"
            | b"tee"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InputAction {
    None,
    Echo,
    Backspace,
    Redraw,
    Execute,
    Cancel,
    Overflow,
}

#[cfg(test)]
mod tests {
    use super::{
        contains_ascii_case, contains_pipeline, format_decimal, format_unsigned, is_builtin,
        memory_unit, parse_i64, redraw_line, resolve_path, split_command, test_expression,
        tokenize, uname_value, InputAction, SerialInput, Shell, MAX_HISTORY, MAX_LINE_LENGTH,
        MAX_WORD_LENGTH,
    };
    use crate::{console, keyboard::KeyEvent};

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
    fn backspace_removes_the_last_letter() {
        let mut shell = Shell::new();
        shell.input(b'a');
        assert_eq!(shell.input(8), InputAction::Backspace);
        shell.input(b'b');
        shell.input(b'\r');
        assert_eq!(shell.command(), b"b");
    }

    #[test]
    fn arrow_keys_move_the_cursor_for_insertion_and_backspace() {
        let mut shell = Shell::new();
        for &byte in b"ac" {
            shell.input(byte);
        }
        assert_eq!(shell.input_event(KeyEvent::Left), InputAction::Redraw);
        assert_eq!(shell.input(b'b'), InputAction::Redraw);
        assert_eq!(shell.line(), b"abc");
        assert_eq!(shell.input_event(KeyEvent::Right), InputAction::Redraw);
        assert_eq!(shell.input(b'd'), InputAction::Echo);
        assert_eq!(shell.line(), b"abcd");
        assert_eq!(shell.input_event(KeyEvent::Left), InputAction::Redraw);
        assert_eq!(shell.input(8), InputAction::Redraw);
        assert_eq!(shell.line(), b"abd");
        assert_eq!(shell.input_event(KeyEvent::Home), InputAction::Redraw);
        assert_eq!(shell.input(8), InputAction::None);
        assert_eq!(shell.input_event(KeyEvent::End), InputAction::Redraw);
        assert_eq!(shell.input(b'!'), InputAction::Echo);
        shell.input(b'\r');
        assert_eq!(shell.command(), b"abd!");
    }

    #[test]
    fn history_arrows_recall_entries_and_restore_the_draft() {
        let mut shell = Shell::new();
        shell.remember_history(b"echo one");
        shell.remember_history(b"echo two");
        for &byte in b"echo draft" {
            shell.input(byte);
        }

        assert_eq!(shell.input_event(KeyEvent::Up), InputAction::Redraw);
        assert_eq!(shell.line(), b"echo two");
        assert_eq!(shell.input_event(KeyEvent::Up), InputAction::Redraw);
        assert_eq!(shell.line(), b"echo one");
        assert_eq!(shell.input_event(KeyEvent::Up), InputAction::None);
        assert_eq!(shell.input_event(KeyEvent::Down), InputAction::Redraw);
        assert_eq!(shell.line(), b"echo two");
        assert_eq!(shell.input_event(KeyEvent::Down), InputAction::Redraw);
        assert_eq!(shell.line(), b"echo draft");
        assert_eq!(shell.input_event(KeyEvent::Down), InputAction::None);
    }

    #[test]
    fn history_navigation_follows_the_oldest_to_newest_ring_order() {
        let mut shell = Shell::new();
        for index in 0..MAX_HISTORY + 2 {
            let entry = [b'c', b'0' + index as u8];
            shell.remember_history(&entry);
        }

        for expected in (2..=9).rev() {
            assert_eq!(shell.input_event(KeyEvent::Up), InputAction::Redraw);
            assert_eq!(shell.line(), [b'c', b'0' + expected]);
        }
        assert_eq!(shell.input_event(KeyEvent::Up), InputAction::None);
        assert_eq!(shell.input_event(KeyEvent::Down), InputAction::Redraw);
        assert_eq!(shell.line(), b"c3");
    }

    #[test]
    fn serial_ansi_sequences_become_shell_navigation_events() {
        let mut input = SerialInput::new();
        for (sequence, expected) in [
            (b"\x1b[A".as_slice(), KeyEvent::Up),
            (b"\x1b[B".as_slice(), KeyEvent::Down),
            (b"\x1b[C".as_slice(), KeyEvent::Right),
            (b"\x1b[D".as_slice(), KeyEvent::Left),
            (b"\x1b[H".as_slice(), KeyEvent::Home),
            (b"\x1b[F".as_slice(), KeyEvent::End),
        ] {
            let mut decoded = None;
            for &byte in sequence {
                decoded = input.decode_serial(byte).or(decoded);
            }
            assert_eq!(decoded, Some(expected));
        }
    }

    #[test]
    fn redraw_erases_a_shorter_history_entry_and_restores_the_cursor() {
        let mut shell = Shell::new();
        for &byte in b"long" {
            shell.input(byte);
        }
        shell.rendered_length = 5;
        shell.cursor = 2;
        console::clear();
        redraw_line(&mut shell);
        assert_eq!(console::take_output(), b"\rlibraryos> long \rlibraryos> lo");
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
    fn tokenizer_handles_quotes_and_empty_words() {
        let tokens = tokenize(b"echo \"hello world\" '' tail");
        assert_eq!(tokens.count, 4);
        assert_eq!(tokens.word(0), Some(b"echo".as_slice()));
        assert_eq!(tokens.word(1), Some(b"hello world".as_slice()));
        assert_eq!(tokens.word(2), Some(b"".as_slice()));
        assert_eq!(tokens.word(3), Some(b"tail".as_slice()));
        assert!(tokenize(b"echo 'unterminated").invalid);
        assert!(tokenize(b"echo trailing\\").invalid);
        let long_word = vec![b'a'; MAX_WORD_LENGTH + 1];
        assert!(tokenize(&long_word).invalid);
        let mut many_words = Vec::new();
        for index in 0..17 {
            if index != 0 {
                many_words.push(b' ');
            }
            many_words.push(b'x');
        }
        assert!(tokenize(&many_words).invalid);
    }

    #[test]
    fn variables_and_aliases_are_stateful() {
        let mut shell = Shell::new();
        assert!(shell.set_variable(b"COLOR", b"blue", false));
        assert_eq!(
            shell.variable(b"COLOR").map(|item| item.value.as_slice()),
            Some(b"blue".as_slice())
        );
        shell.print_or_set_alias(b"ll='ls /etc'");
        assert_eq!(shell.alias(b"ll").unwrap().value.as_slice(), b"ls /etc");
        assert!(shell.unset_variable(b"COLOR"));
        assert!(shell.variable(b"COLOR").is_none());
    }

    #[test]
    fn paths_resolve_relative_to_shell_cwd() {
        let shell = Shell::new();
        let (path, length) = resolve_path(&shell, b"etc/os-release").unwrap();
        assert_eq!(&path[..length], b"/etc/os-release");
        let (path, length) = resolve_path(&shell, b"/lib/../etc").unwrap();
        assert_eq!(&path[..length], b"/etc");
    }

    #[test]
    fn test_expression_supports_common_comparisons() {
        let shell = Shell::new();
        assert!(test_expression(&shell, b"1 -eq 1"));
        assert!(test_expression(&shell, b"abc != def"));
        assert!(test_expression(&shell, b"-d /etc"));
        assert!(!test_expression(&shell, b"-f /etc"));
        assert!(test_expression(&shell, b"! -z value"));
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
    fn numeric_and_search_helpers_work() {
        assert_eq!(parse_i64(b"-42"), Some(-42));
        assert_eq!(parse_i64(b"12x"), None);
        assert_eq!(parse_i64(b"-"), None);
        let mut number = [0u8; 32];
        let length = format_decimal(-42, &mut number);
        assert_eq!(&number[..length], b"-42");
        let length = format_unsigned(u64::MAX, &mut number);
        assert_eq!(&number[..length], b"18446744073709551615");
        assert!(contains_ascii_case(b"LibraryOS", b"library", true));
        assert!(!contains_ascii_case(b"LibraryOS", b"linux", true));
        assert_eq!(memory_unit(b""), Some((1024, b"KiB".as_slice())));
        assert_eq!(memory_unit(b"-m"), Some((1024 * 1024, b"MiB".as_slice())));
        assert_eq!(memory_unit(b"-b"), Some((1, b"B".as_slice())));
        assert_eq!(memory_unit(b"-x"), None);
    }

    #[test]
    fn echo_printf_and_aliases_execute_with_shell_state() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"echo -n hello"));
        assert_eq!(console::take_output(), b"hello");
        assert!(shell.execute_line(b"printf -v NUMBER 42"));
        assert!(console::take_output().is_empty());
        assert!(shell.execute_line(b"printf '%s:%d:%u\\n' \"$NUMBER\" \"$NUMBER\" -1"));
        assert_eq!(console::take_output(), b"42:42:18446744073709551615\n");
        assert!(shell.execute_line(b"alias ll='ls /etc'"));
        assert!(shell.execute_line(b"ll"));
        assert_eq!(console::take_output(), b"os-release\r\n");
        assert!(shell.execute_line(b"[ 2 -gt 1 ]"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"echo $?"));
        assert_eq!(console::take_output(), b"0\r\n");
        assert!(shell.execute_line(b"false"));
        assert!(shell.execute_line(b"echo $? $$"));
        assert_eq!(console::take_output(), b"1 1\r\n");
        assert!(shell.execute_line(b"echo 'unterminated"));
        assert_eq!(shell.last_status, 2);
        assert_eq!(
            console::take_output(),
            b"shell: invalid quoting or input is too long\r\n"
        );
        assert!(shell.execute_line(b"command -v echo"));
        assert_eq!(console::take_output(), b"echo\r\n");
        assert!(shell.execute_line(b"command -v missing"));
        assert_eq!(shell.last_status, 127);
    }

    #[test]
    fn quoted_and_escaped_command_names_execute() {
        console::take_output();
        let mut shell = Shell::new();
        for line in [
            b"\"echo\" quoted".as_slice(),
            b"'echo' quoted",
            b"\\echo quoted",
        ] {
            assert!(shell.execute_line(line));
            assert_eq!(shell.last_status, 0);
            assert_eq!(console::take_output(), b"quoted\r\n");
        }
    }

    #[test]
    fn read_only_command_stubs_are_reported_as_builtins() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"type rm"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(console::take_output(), b"rm is a shell builtin\r\n");
        assert!(shell.execute_line(b"command -v cp"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(console::take_output(), b"cp\r\n");
        assert!(shell.execute_line(b"rm file"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"shell: the boot filesystem is read-only\r\n"
        );
    }

    #[test]
    fn eval_environment_and_umask_follow_shell_semantics() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"eval 'echo eval-ok'"));
        assert_eq!(console::take_output(), b"eval-ok\r\n");
        assert!(shell.execute_line(b"declare HIDDEN=value"));
        assert!(shell.execute_line(b"export VISIBLE=shown"));
        assert!(shell.execute_line(b"printenv HIDDEN"));
        assert_eq!(shell.last_status, 1);
        assert!(console::take_output().is_empty());
        assert!(shell.execute_line(b"printenv VISIBLE"));
        assert_eq!(console::take_output(), b"shown\r\n");
        assert!(shell.execute_line(b"umask"));
        assert_eq!(console::take_output(), b"0022\r\n");
        assert!(shell.execute_line(b"umask 077"));
        assert!(shell.execute_line(b"umask"));
        assert_eq!(console::take_output(), b"0077\r\n");
        assert!(shell.execute_line(b"umask 1000"));
        assert_eq!(shell.last_status, 2);
        assert_eq!(console::take_output(), b"umask: invalid mask\r\n");
    }

    #[test]
    fn date_prints_the_cmos_rtc_time() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"date"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(console::take_output(), b"2026-11-29 13:45:26\r\n");
        assert!(shell.execute_line(b"date --help"));
        assert_eq!(shell.last_status, 0);
        assert!(console::take_output().ends_with(b"YYYY-MM-DD HH:MM:SS\r\n"));
        assert!(shell.execute_line(b"date +%F"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"date: options and formats are not supported\r\n"
        );
        assert!(shell.execute_line(b"type date"));
        assert_eq!(console::take_output(), b"date is a shell builtin\r\n");
    }

    #[test]
    fn time_executes_the_command_after_the_prefix() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"time echo hello"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(
            console::take_output(),
            b"hello\r\nshell: time measurement is not available\r\n"
        );
        assert!(shell.execute_line(b"time"));
        assert_eq!(shell.last_status, 2);
        assert_eq!(console::take_output(), b"time: missing command\r\n");
    }

    #[test]
    fn filesystem_commands_report_success_and_failure() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"cd /etc"));
        assert!(shell.execute_line(b"pwd"));
        assert_eq!(console::take_output(), b"/etc\r\n");
        assert!(shell.execute_line(b"cat os-release"));
        assert_eq!(console::take_output(), b"NAME=LibraryOS\r\n");
        assert!(shell.execute_line(b"grep LibraryOS os-release"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(console::take_output(), b"NAME=LibraryOS\r\n");
        assert!(shell.execute_line(b"grep absent os-release"));
        assert_eq!(shell.last_status, 1);
        assert!(console::take_output().is_empty());
        assert!(shell.execute_line(b"cat missing"));
        assert_eq!(shell.last_status, 1);
        assert!(console::take_output().ends_with(b"No such file or directory\r\n"));
    }

    #[test]
    fn pipeline_detection_respects_quotes_and_escapes() {
        assert!(contains_pipeline(b"echo hi | cat"));
        assert!(!contains_pipeline(b"echo 'a|b'"));
        assert!(!contains_pipeline(b"echo \"a|b\""));
        assert!(!contains_pipeline(b"echo a\\|b"));
    }

    #[test]
    fn live_installation_and_kernel_transition_are_builtins() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"install --help"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(
            console::take_output(),
            b"install: open the LibraryOS volume/disk installation interface\r\n"
        );
        assert!(shell.execute_line(b"install"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"run-init unexpected"));
        assert_eq!(shell.last_status, 2);
        assert!(!shell.start_kernel);
        assert!(!shell.execute_line(b"run-init"));
        assert!(shell.start_kernel);
        assert!(is_builtin(b"install"));
        assert!(is_builtin(b"run-init"));
    }
}
