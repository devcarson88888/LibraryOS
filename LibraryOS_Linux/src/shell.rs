use crate::{
    arch::x86_64, console, installer, keyboard, memory, net, rtc, ssh, uefi, upgrade, version, vfs,
    wifi,
};

#[path = "shell/arithmetic.rs"]
mod arithmetic;
#[path = "shell/nano.rs"]
mod nano;
#[path = "shell/parse.rs"]
mod parse;

const MAX_LINE_LENGTH: usize = 256;
const MAX_WORDS: usize = 16;
const MAX_WORD_LENGTH: usize = 128;
const MAX_VARIABLES: usize = 32;
const MAX_ALIASES: usize = 8;
const MAX_HISTORY: usize = 8;
const MAX_DIRECTORIES: usize = 8;
const MAX_SCRIPT_LENGTH: usize = 4096;
const MAX_FUNCTIONS: usize = 8;
const MAX_FUNCTION_LENGTH: usize = 512;
const MAX_ARRAYS: usize = 6;
const MAX_ARRAY_VALUES: usize = 16;
const MAX_SCOPES: usize = 6;
const MAX_POSITIONALS: usize = 16;
const MAX_COMPLETIONS: usize = 8;
const MAX_DISABLED_BUILTINS: usize = 16;
const MAX_TRAPS: usize = 4;
const MAX_EXECUTION_STEPS: usize = 10_000;
const CONTINUATION_PROMPT: &[u8] = b"...> ";
const OS_NAME: &[u8] = b"LibraryOS";
const OS_VERSION: &[u8] = version::VERSION;
const ARCH_NAME: &[u8] = b"x86_64";
const UNAME_ALL: &[u8] = version::UNAME_ALL;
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
    Csi(u8),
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

    fn is_escape_pending(&self) -> bool {
        self.escape != SerialEscape::None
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
                    SerialEscape::Csi(0)
                } else {
                    SerialEscape::None
                };
                (byte != b'[').then_some(keyboard::KeyEvent::Byte(byte))
            }
            SerialEscape::Csi(digit) => {
                if (b'1'..=b'9').contains(&byte) {
                    self.escape = SerialEscape::Csi(byte - b'0');
                    return None;
                }
                self.escape = SerialEscape::None;
                match byte {
                    b'A' => Some(keyboard::KeyEvent::Up),
                    b'B' => Some(keyboard::KeyEvent::Down),
                    b'C' => Some(keyboard::KeyEvent::Right),
                    b'D' => Some(keyboard::KeyEvent::Left),
                    b'H' => Some(keyboard::KeyEvent::Home),
                    b'F' => Some(keyboard::KeyEvent::End),
                    b'~' => match digit {
                        3 => Some(keyboard::KeyEvent::Delete),
                        5 => Some(keyboard::KeyEvent::PageUp),
                        6 => Some(keyboard::KeyEvent::PageDown),
                        _ => None,
                    },
                    _ => None,
                }
            }
        }
    }
}

pub fn run() -> ! {
    match run_shell(false, None, false) {
        ShellExit::Halt => x86_64::halt_forever(),
        ShellExit::StartKernel => {
            console::write(b"shell: run-init is only available in the live UEFI shell\r\n");
            x86_64::halt_forever();
        }
    }
}

pub fn run_live(con_in: *mut uefi::SimpleTextInputProtocol) -> ShellExit {
    run_shell(true, core::ptr::NonNull::new(con_in), false)
}

/// Minimal safe-mode shell: no VFS, networking or kernel transitions.
pub fn run_safe(con_in: *mut uefi::SimpleTextInputProtocol) -> ShellExit {
    run_shell(true, core::ptr::NonNull::new(con_in), true)
}

fn run_shell(live: bool, uefi_input: UefiInput, safe_mode: bool) -> ShellExit {
    let mut shell = Shell::new();
    shell.uefi_input = uefi_input;
    shell.live = live;
    shell.safe_mode = safe_mode;
    let mut keyboard_input = keyboard::Keyboard::new();
    let mut serial_input = SerialInput::new();
    let mut serial_latched = false;
    if uefi_input.is_none() {
        keyboard_input.init();
    }
    if live {
        if !safe_mode {
            console::write(b"\r\nLibraryOS live shell\r\nType 'help' for available commands.\r\n");
        }
    } else {
        console::write(b"\r\nLibraryOS kernel shell\r\nType 'help' for available commands.\r\n");
    }
    print_prompt(&mut shell);

    loop {
        // COM1 may be served by the firmware terminal driver (input then
        // arrives via ConIn) or not (VMware); prefer ConIn and only take a
        // serial byte once the firmware declines to claim it, so one byte is
        // never consumed twice.
        let event = if let Some(input) = uefi_input {
            match keyboard_input.poll_event_uefi(input.as_ptr()) {
                Some(event) => Some(event),
                None if serial_input.is_escape_pending() => serial_input.poll(),
                None if serial_latched && console::serial_pending() => serial_input.poll(),
                None if console::serial_pending() => {
                    let claimed = wait_for_conin(input.as_ptr(), CONIN_SETTLE_MILLIS);
                    let event = if claimed {
                        keyboard_input.poll_event_uefi(input.as_ptr())
                    } else {
                        None
                    };
                    if let Some(event) = event {
                        Some(event)
                    } else {
                        serial_latched = true;
                        serial_input.poll()
                    }
                }
                None => None,
            }
        } else {
            keyboard_input.poll_event().or_else(|| serial_input.poll())
        };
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
                shell.clear_pending_script();
                print_prompt(&mut shell);
            }
            InputAction::Overflow => {
                console::write(b"\x07\r\nshell: input too long\r\n");
                shell.clear_pending_script();
                print_prompt(&mut shell);
            }
        }
    }
}

const CONIN_SETTLE_MILLIS: usize = 50;

fn wait_for_conin(con_in: *mut uefi::SimpleTextInputProtocol, millis: usize) -> bool {
    for _ in 0..millis {
        if unsafe { uefi::conin_event_ready(con_in) } {
            return true;
        }
        if !uefi::stall(1000) {
            return false;
        }
    }
    unsafe { uefi::conin_event_ready(con_in) }
}

fn print_prompt(shell: &mut Shell) {
    shell.rendered_length = 0;
    write_prompt(shell);
}

fn write_prompt(shell: &Shell) {
    if shell.pending_length != 0 {
        console::write(CONTINUATION_PROMPT);
        return;
    }
    console::write(OS_NAME);
    if shell.safe_mode {
        console::write(b" > ");
        return;
    }
    console::write(b" ");
    let directory = shell.current_directory();
    console::write(directory);
    if directory != b"/" {
        console::write(b"/");
    }
    console::write(b" > ");
}

fn redraw_line(shell: &mut Shell) {
    console::write(b"\r");
    write_prompt(shell);
    console::write(&shell.line[..shell.line_length]);
    for _ in shell.line_length..shell.rendered_length {
        console::write(b" ");
    }
    console::write(b"\r");
    write_prompt(shell);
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
    scope: u8,
}

const EMPTY_VARIABLE: Variable = Variable {
    name: [0; 32],
    name_length: 0,
    value: StoredText::EMPTY,
    exported: false,
    readonly: false,
    scope: 0,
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

#[derive(Clone, Copy)]
struct Function {
    name: [u8; 32],
    name_length: usize,
    body: [u8; MAX_FUNCTION_LENGTH],
    body_length: usize,
}

const EMPTY_FUNCTION: Function = Function {
    name: [0; 32],
    name_length: 0,
    body: [0; MAX_FUNCTION_LENGTH],
    body_length: 0,
};

#[derive(Clone, Copy)]
struct Array {
    name: [u8; 32],
    name_length: usize,
    values: [StoredText; MAX_ARRAY_VALUES],
    present: [bool; MAX_ARRAY_VALUES],
    value_count: usize,
}

const EMPTY_ARRAY: Array = Array {
    name: [0; 32],
    name_length: 0,
    values: [StoredText::EMPTY; MAX_ARRAY_VALUES],
    present: [false; MAX_ARRAY_VALUES],
    value_count: 0,
};

#[derive(Clone, Copy)]
struct CallFrame {
    name: [u8; 32],
    name_length: usize,
    positionals: [[u8; MAX_WORD_LENGTH]; MAX_POSITIONALS],
    positional_lengths: [usize; MAX_POSITIONALS],
    positional_count: usize,
    optind: usize,
    cluster: usize,
}

const EMPTY_FRAME: CallFrame = CallFrame {
    name: [0; 32],
    name_length: 0,
    positionals: [[0; MAX_WORD_LENGTH]; MAX_POSITIONALS],
    positional_lengths: [0; MAX_POSITIONALS],
    positional_count: 0,
    optind: 1,
    cluster: 1,
};

#[derive(Clone, Copy)]
struct Completion {
    name: [u8; 32],
    name_length: usize,
    wordlist: StoredText,
    action: u8,
    prefix: StoredText,
    suffix: StoredText,
}

const EMPTY_COMPLETION: Completion = Completion {
    name: [0; 32],
    name_length: 0,
    wordlist: StoredText::EMPTY,
    action: 0,
    prefix: StoredText::EMPTY,
    suffix: StoredText::EMPTY,
};

#[derive(Clone, Copy)]
struct Trap {
    name: [u8; 16],
    name_length: usize,
    action: StoredText,
}

const EMPTY_TRAP: Trap = Trap {
    name: [0; 16],
    name_length: 0,
    action: StoredText::EMPTY,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Normal,
    Break(usize),
    Continue(usize),
    Return,
}

#[derive(Clone, Copy)]
struct ShellOptions {
    allexport: bool,
    errexit: bool,
    nounset: bool,
    xtrace: bool,
    noclobber: bool,
    nullglob: bool,
}

impl ShellOptions {
    const EMPTY: Self = Self {
        allexport: false,
        errexit: false,
        nounset: false,
        xtrace: false,
        noclobber: false,
        nullglob: false,
    };
}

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
    functions: [Function; MAX_FUNCTIONS],
    function_count: usize,
    arrays: [Array; MAX_ARRAYS],
    array_count: usize,
    frames: [CallFrame; MAX_SCOPES],
    frame_count: usize,
    completions: [Completion; MAX_COMPLETIONS],
    completion_count: usize,
    disabled_builtins: [StoredText; MAX_DISABLED_BUILTINS],
    disabled_builtin_count: usize,
    traps: [Trap; MAX_TRAPS],
    trap_count: usize,
    options: ShellOptions,
    flow: Flow,
    loop_depth: usize,
    alias_depth: usize,
    condition_depth: usize,
    execution_steps: usize,
    pending_script: [u8; MAX_SCRIPT_LENGTH],
    pending_length: usize,
    bypass_builtin: bool,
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
    source_depth: usize,
    start_kernel: bool,
    live: bool,
    safe_mode: bool,
    uefi_input: UefiInput,
}

impl arithmetic::Variables for Shell {
    fn get(&self, name: &[u8]) -> Option<i64> {
        self.variable(name)
            .and_then(|variable| parse_i64(variable.value.as_slice()))
    }

    fn set(&mut self, name: &[u8], value: i64) -> bool {
        let mut bytes = [0u8; 32];
        let length = format_decimal(value, &mut bytes);
        self.set_variable(name, &bytes[..length], false)
    }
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
            functions: [EMPTY_FUNCTION; MAX_FUNCTIONS],
            function_count: 0,
            arrays: [EMPTY_ARRAY; MAX_ARRAYS],
            array_count: 0,
            frames: [EMPTY_FRAME; MAX_SCOPES],
            frame_count: 1,
            completions: [EMPTY_COMPLETION; MAX_COMPLETIONS],
            completion_count: 0,
            disabled_builtins: [StoredText::EMPTY; MAX_DISABLED_BUILTINS],
            disabled_builtin_count: 0,
            traps: [EMPTY_TRAP; MAX_TRAPS],
            trap_count: 0,
            options: ShellOptions::EMPTY,
            flow: Flow::Normal,
            loop_depth: 0,
            alias_depth: 0,
            condition_depth: 0,
            execution_steps: 0,
            pending_script: [0; MAX_SCRIPT_LENGTH],
            pending_length: 0,
            bypass_builtin: false,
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
            source_depth: 0,
            start_kernel: false,
            live: false,
            safe_mode: false,
            uefi_input: None,
        };
        shell.current_directory[0] = b'/';
        shell.previous_directory[0] = b'/';
        shell.frames[0].name[..9].copy_from_slice(b"libraryos");
        shell.frames[0].name_length = 9;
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
            keyboard::KeyEvent::Delete => {
                if self.cursor == self.line_length {
                    InputAction::None
                } else {
                    self.line
                        .copy_within(self.cursor + 1..self.line_length, self.cursor);
                    self.line_length -= 1;
                    InputAction::Redraw
                }
            }
            keyboard::KeyEvent::PageUp | keyboard::KeyEvent::PageDown => InputAction::None,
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

    fn current_frame(&self) -> &CallFrame {
        &self.frames[self.frame_count - 1]
    }

    fn current_frame_mut(&mut self) -> &mut CallFrame {
        &mut self.frames[self.frame_count - 1]
    }

    fn positional(&self, number: usize) -> Option<&[u8]> {
        let frame = self.current_frame();
        if number == 0 {
            let frame = &self.frames[0];
            return Some(&frame.name[..frame.name_length]);
        }
        let index = number.checked_sub(1)?;
        if index < frame.positional_count {
            Some(&frame.positionals[index][..frame.positional_lengths[index]])
        } else {
            None
        }
    }

    fn set_positionals(&mut self, tokens: &TokenList, start: usize) -> bool {
        let count = tokens.count.saturating_sub(start);
        if count > MAX_POSITIONALS {
            return false;
        }
        let frame = self.current_frame_mut();
        frame.positional_count = count;
        frame.optind = 1;
        frame.cluster = 1;
        for (index, word) in tokens.words(start, tokens.count).enumerate() {
            frame.positionals[index][..word.len()].copy_from_slice(word);
            frame.positional_lengths[index] = word.len();
        }
        true
    }

    fn shift_positionals(&mut self, count: usize) -> bool {
        let frame = self.current_frame_mut();
        if count > frame.positional_count {
            return false;
        }
        for index in count..frame.positional_count {
            frame.positionals[index - count] = frame.positionals[index];
            frame.positional_lengths[index - count] = frame.positional_lengths[index];
        }
        frame.positional_count -= count;
        frame.optind = 1;
        frame.cluster = 1;
        true
    }

    fn function_index(&self, name: &[u8]) -> Option<usize> {
        self.functions[..self.function_count]
            .iter()
            .position(|function| {
                function.name_length == name.len() && function.name[..function.name_length] == *name
            })
    }

    fn define_function(&mut self, name: &[u8], body: &[u8]) -> bool {
        if !valid_name(name) || body.len() > MAX_FUNCTION_LENGTH {
            return false;
        }
        let function = Function {
            name: [0; 32],
            name_length: name.len(),
            body: [0; MAX_FUNCTION_LENGTH],
            body_length: body.len(),
        };
        let mut function = function;
        function.name[..name.len()].copy_from_slice(name);
        function.body[..body.len()].copy_from_slice(body);
        if let Some(index) = self.function_index(name) {
            self.functions[index] = function;
        } else if self.function_count < MAX_FUNCTIONS {
            self.functions[self.function_count] = function;
            self.function_count += 1;
        } else {
            return false;
        }
        true
    }

    fn push_function_frame(&mut self, name: &[u8], tokens: &TokenList, start: usize) -> bool {
        if self.frame_count == MAX_SCOPES || tokens.count.saturating_sub(start) > MAX_POSITIONALS {
            return false;
        }
        self.frame_count += 1;
        self.frames[self.frame_count - 1] = EMPTY_FRAME;
        self.frames[self.frame_count - 1].name[..name.len()].copy_from_slice(name);
        self.frames[self.frame_count - 1].name_length = name.len();
        if !self.set_positionals(tokens, start) {
            self.frame_count -= 1;
            return false;
        }
        true
    }

    fn pop_function_frame(&mut self) {
        if self.frame_count > 1 {
            self.frame_count -= 1;
            let scope = self.frame_count as u8;
            let mut index = 0usize;
            while index < self.variable_count {
                if self.variables[index].scope >= scope {
                    for next in index + 1..self.variable_count {
                        self.variables[next - 1] = self.variables[next];
                    }
                    self.variable_count -= 1;
                } else {
                    index += 1;
                }
            }
        }
    }

    fn set_local_variable(&mut self, name: &[u8], value: &[u8], readonly: bool) -> bool {
        if self.frame_count <= 1 || !valid_name(name) {
            return false;
        }
        let allexport = self.options.allexport;
        let scope = (self.frame_count - 1) as u8;
        if let Some(variable) =
            self.variables[..self.variable_count]
                .iter_mut()
                .rev()
                .find(|variable| {
                    variable.scope == scope
                        && variable.name_length == name.len()
                        && variable.name[..variable.name_length] == *name
                })
        {
            if variable.readonly {
                return false;
            }
            let Some(value) = StoredText::from_bytes(value) else {
                return false;
            };
            variable.value = value;
            variable.readonly |= readonly;
            variable.exported |= allexport;
            return true;
        }
        if self.variable_count == MAX_VARIABLES {
            return false;
        }
        let Some(value) = StoredText::from_bytes(value) else {
            return false;
        };
        self.variables[self.variable_count] = Variable {
            name: [0; 32],
            name_length: name.len(),
            value,
            exported: self.options.allexport,
            readonly,
            scope,
        };
        self.variables[self.variable_count].name[..name.len()].copy_from_slice(name);
        self.variable_count += 1;
        true
    }

    fn array(&self, name: &[u8]) -> Option<&Array> {
        self.arrays[..self.array_count].iter().find(|array| {
            array.name_length == name.len() && array.name[..array.name_length] == *name
        })
    }

    fn array_mut(&mut self, name: &[u8]) -> Option<&mut Array> {
        self.arrays[..self.array_count].iter_mut().find(|array| {
            array.name_length == name.len() && array.name[..array.name_length] == *name
        })
    }

    fn ensure_array(&mut self, name: &[u8]) -> bool {
        if !valid_name(name) {
            return false;
        }
        if self.array(name).is_some() {
            return true;
        }
        if self.array_count == MAX_ARRAYS {
            return false;
        }
        self.arrays[self.array_count].name[..name.len()].copy_from_slice(name);
        self.arrays[self.array_count].name_length = name.len();
        self.array_count += 1;
        true
    }

    fn set_array_value(&mut self, name: &[u8], index: usize, value: &[u8]) -> bool {
        if !self.ensure_array(name) || index >= MAX_ARRAY_VALUES {
            return false;
        }
        let Some(stored) = StoredText::from_bytes(value) else {
            return false;
        };
        let array = self.array_mut(name).unwrap();
        array.values[index] = stored;
        array.present[index] = true;
        array.value_count = array.value_count.max(index + 1);
        true
    }

    fn unset_array(&mut self, name: &[u8]) -> bool {
        let Some(index) = self.arrays[..self.array_count].iter().position(|array| {
            array.name_length == name.len() && array.name[..array.name_length] == *name
        }) else {
            return false;
        };
        for next in index + 1..self.array_count {
            self.arrays[next - 1] = self.arrays[next];
        }
        self.array_count -= 1;
        true
    }

    fn unset_array_element(&mut self, target: &[u8]) -> bool {
        let Some((name, index_text)) = target.rsplit_once(|&byte| byte == b'[') else {
            return false;
        };
        let Some(index_text) = index_text.strip_suffix(b"]") else {
            return false;
        };
        let Some(index) = parse_usize(index_text) else {
            return false;
        };
        let Some(array) = self.array_mut(name) else {
            return false;
        };
        if index >= array.value_count || !array.present[index] {
            return true;
        }
        array.values[index] = StoredText::EMPTY;
        array.present[index] = false;
        while array.value_count > 0 && !array.present[array.value_count - 1] {
            array.value_count -= 1;
        }
        true
    }

    fn builtin_enabled(&self, name: &[u8]) -> bool {
        !self.disabled_builtins[..self.disabled_builtin_count]
            .iter()
            .any(|disabled| disabled.as_slice() == name)
    }

    fn set_builtin_enabled(&mut self, name: &[u8], enabled: bool) -> bool {
        if !is_builtin(name) {
            return false;
        }
        let existing = self.disabled_builtins[..self.disabled_builtin_count]
            .iter()
            .position(|disabled| disabled.as_slice() == name);
        if enabled {
            if let Some(index) = existing {
                for next in index + 1..self.disabled_builtin_count {
                    self.disabled_builtins[next - 1] = self.disabled_builtins[next];
                }
                self.disabled_builtin_count -= 1;
            }
        } else if existing.is_none() {
            if self.disabled_builtin_count == MAX_DISABLED_BUILTINS {
                return false;
            }
            self.disabled_builtins[self.disabled_builtin_count] =
                StoredText::from_bytes(name).unwrap();
            self.disabled_builtin_count += 1;
        }
        true
    }

    fn option(&self, name: &[u8]) -> Option<bool> {
        match name {
            b"allexport" | b"-a" => Some(self.options.allexport),
            b"errexit" | b"-e" => Some(self.options.errexit),
            b"nounset" | b"-u" => Some(self.options.nounset),
            b"xtrace" | b"-x" => Some(self.options.xtrace),
            b"noclobber" | b"-C" => Some(self.options.noclobber),
            b"nullglob" => Some(self.options.nullglob),
            _ => None,
        }
    }

    fn set_option(&mut self, name: &[u8], enabled: bool) -> bool {
        match name {
            b"allexport" | b"-a" => self.options.allexport = enabled,
            b"errexit" | b"-e" => self.options.errexit = enabled,
            b"nounset" | b"-u" => self.options.nounset = enabled,
            b"xtrace" | b"-x" => self.options.xtrace = enabled,
            b"noclobber" | b"-C" => self.options.noclobber = enabled,
            b"nullglob" => self.options.nullglob = enabled,
            _ => return false,
        }
        true
    }

    fn clear_pending_script(&mut self) {
        self.pending_length = 0;
    }

    fn execute_current(&mut self) -> bool {
        let mut line = [0u8; MAX_LINE_LENGTH];
        line[..self.command_length].copy_from_slice(&self.command[..self.command_length]);
        let length = self.command_length;
        if self.pending_length == 0 {
            self.remember_history(&line[..length]);
        }
        let separator = if self.pending_length == 0 { 0 } else { 1 };
        if self.pending_length + separator + length + 1 > MAX_SCRIPT_LENGTH {
            console::write(b"shell: input too long\r\n");
            self.clear_pending_script();
            self.last_status = 2;
            return true;
        }
        if separator != 0 {
            self.pending_script[self.pending_length] = b'\n';
            self.pending_length += 1;
        }
        self.pending_script[self.pending_length..self.pending_length + length]
            .copy_from_slice(&line[..length]);
        self.pending_length += length;
        self.pending_script[self.pending_length] = b'\n';
        self.pending_length += 1;

        let program = parse::parse(&self.pending_script[..self.pending_length]);
        if program.incomplete {
            return true;
        }
        self.clear_pending_script();
        match program.error {
            parse::ParseError::None => {
                self.flow = Flow::Normal;
                self.execute_program(&program, program.root)
            }
            parse::ParseError::TooLarge => {
                console::write(b"shell: script is too large\r\n");
                self.last_status = 2;
                true
            }
            parse::ParseError::TooDeep => {
                console::write(b"shell: script nesting is too deep\r\n");
                self.last_status = 2;
                true
            }
            parse::ParseError::Syntax => {
                console::write(b"shell: syntax error near unexpected token\r\n");
                self.last_status = 2;
                true
            }
        }
    }

    fn execute_script(&mut self, source: &[u8]) -> bool {
        let program = parse::parse(source);
        if !program.is_complete() {
            console::write(b"shell: syntax error in script\r\n");
            self.last_status = 2;
            return true;
        }
        self.execute_program(&program, program.root)
    }

    fn execute_line(&mut self, line: &[u8]) -> bool {
        let line = trim_spaces(line);
        if line.is_empty() {
            self.last_status = 0;
            return true;
        }
        let program = parse::parse(line);
        if !program.is_complete() {
            console::write(b"shell: syntax error or incomplete input\r\n");
            self.last_status = 2;
            return true;
        }
        self.flow = Flow::Normal;
        self.execute_program(&program, program.root)
    }

    fn execute_program(&mut self, program: &parse::Program, root: u16) -> bool {
        if self.script_depth == 8 {
            console::write(b"shell: script nesting is too deep\r\n");
            self.last_status = 1;
            return true;
        }
        self.script_depth += 1;
        if self.script_depth == 1 {
            self.execution_steps = 0;
        }
        if root == u16::MAX {
            self.last_status = 0;
            self.script_depth -= 1;
            return true;
        }
        let keep_running = self.execute_list(program, root);
        self.script_depth -= 1;
        keep_running
    }

    fn execute_list(&mut self, program: &parse::Program, mut index: u16) -> bool {
        while index != u16::MAX {
            let Some(node) = program.node(index) else {
                break;
            };
            if !self.execute_node(program, node) {
                return false;
            }
            if self.options.errexit
                && self.condition_depth == 0
                && self.last_status != 0
                && matches!(self.flow, Flow::Normal)
            {
                console::write(b"LibraryOS: shell halted by errexit\r\n");
                return false;
            }
            if !matches!(self.flow, Flow::Normal) {
                break;
            }
            index = node.next;
        }
        true
    }

    fn execute_condition(&mut self, program: &parse::Program, index: u16) -> bool {
        self.condition_depth += 1;
        let keep_running = self.execute_list(program, index);
        self.condition_depth -= 1;
        keep_running
    }

    fn execute_node(&mut self, program: &parse::Program, node: &parse::Node) -> bool {
        self.execution_steps += 1;
        if self.execution_steps > MAX_EXECUTION_STEPS {
            console::write(b"shell: execution limit exceeded\r\n");
            self.last_status = 124;
            return false;
        }
        match node.kind {
            parse::NodeKind::Simple => {
                let source = &program_source(program)[node.start as usize..node.end as usize];
                self.execute_simple(source)
            }
            parse::NodeKind::Group => self.execute_list(program, node.child),
            parse::NodeKind::Function => {
                let source = program_source(program);
                let name = &source[node.aux_start as usize..node.aux_end as usize];
                let body = &source[node.third_start as usize..node.third_end as usize];
                if self.define_function(name, body) {
                    self.last_status = 0;
                } else {
                    console::write(b"shell: cannot define function\r\n");
                    self.last_status = 1;
                }
                true
            }
            parse::NodeKind::If => {
                if !self.execute_condition(program, node.child) {
                    return false;
                }
                if matches!(self.flow, Flow::Normal) {
                    let branch = if self.last_status == 0 {
                        node.aux
                    } else {
                        node.third
                    };
                    if branch == u16::MAX {
                        self.last_status = 0;
                        true
                    } else {
                        self.execute_list(program, branch)
                    }
                } else {
                    true
                }
            }
            parse::NodeKind::While | parse::NodeKind::Until => {
                self.execute_loop(program, node, matches!(node.kind, parse::NodeKind::Until))
            }
            parse::NodeKind::For | parse::NodeKind::Select => {
                self.execute_for(program, node, matches!(node.kind, parse::NodeKind::Select))
            }
            parse::NodeKind::Case => self.execute_case(program, node),
            parse::NodeKind::Arithmetic => {
                let expression = &program_source(program)[node.start as usize..node.end as usize];
                match self.evaluate_arithmetic(expression) {
                    Some(0) => {
                        self.last_status = 1;
                        true
                    }
                    Some(_) => {
                        self.last_status = 0;
                        true
                    }
                    None => {
                        console::write(b"shell: invalid arithmetic expression\r\n");
                        self.last_status = 1;
                        true
                    }
                }
            }
            parse::NodeKind::And => {
                if !self.execute_condition(program, node.child) {
                    return false;
                }
                if self.last_status == 0 && matches!(self.flow, Flow::Normal) {
                    self.execute_condition(program, node.aux)
                } else {
                    true
                }
            }
            parse::NodeKind::Or => {
                if !self.execute_condition(program, node.child) {
                    return false;
                }
                if self.last_status != 0 && matches!(self.flow, Flow::Normal) {
                    self.execute_condition(program, node.aux)
                } else {
                    true
                }
            }
            parse::NodeKind::Not => {
                if !self.execute_condition(program, node.child) {
                    return false;
                }
                if matches!(self.flow, Flow::Normal) {
                    self.last_status = i64::from(self.last_status == 0);
                }
                true
            }
            parse::NodeKind::Pipeline => {
                console::write(
                    b"shell: pipelines are not supported by the single-process kernel\r\n",
                );
                self.last_status = 2;
                true
            }
            parse::NodeKind::CaseArm => true,
        }
    }

    fn execute_loop(&mut self, program: &parse::Program, node: &parse::Node, until: bool) -> bool {
        self.loop_depth += 1;
        let mut iterated = false;
        let mut body_status = 0i64;
        loop {
            if !self.execute_condition(program, node.child) {
                self.loop_depth -= 1;
                return false;
            }
            if !matches!(self.flow, Flow::Normal) {
                match self.flow {
                    Flow::Break(1) => {
                        self.flow = Flow::Normal;
                        break;
                    }
                    Flow::Continue(1) => {
                        self.flow = Flow::Normal;
                        continue;
                    }
                    Flow::Break(count) => self.flow = Flow::Break(count - 1),
                    Flow::Continue(count) => self.flow = Flow::Continue(count - 1),
                    Flow::Return | Flow::Normal => {}
                }
                break;
            }
            let ready = if until {
                self.last_status != 0
            } else {
                self.last_status == 0
            };
            if !ready {
                break;
            }
            iterated = true;
            if !self.execute_list(program, node.aux) {
                self.loop_depth -= 1;
                return false;
            }
            if matches!(self.flow, Flow::Normal) {
                body_status = self.last_status;
            }
            match self.flow {
                Flow::Normal => {}
                Flow::Break(1) => {
                    self.flow = Flow::Normal;
                    break;
                }
                Flow::Continue(1) => self.flow = Flow::Normal,
                _ => break,
            }
        }
        let flow = self.flow;
        self.loop_depth -= 1;
        self.flow = match flow {
            Flow::Break(count) if count > 1 => Flow::Break(count - 1),
            Flow::Continue(count) if count > 1 => Flow::Continue(count - 1),
            other => other,
        };
        if matches!(self.flow, Flow::Normal) {
            self.last_status = if iterated { body_status } else { 0 };
        }
        true
    }

    fn execute_for(&mut self, program: &parse::Program, node: &parse::Node, select: bool) -> bool {
        let source = program_source(program);
        if node.aux_start == node.aux_end {
            return self.execute_arithmetic_for(program, node);
        }
        let name = &source[node.aux_start as usize..node.aux_end as usize];
        let value_source = if node.aux == 1 {
            &b"\"$@\""[..]
        } else {
            &source[node.third_start as usize..node.third_end as usize]
        };
        let values = self.expand_word_list(value_source);
        if values.invalid {
            console::write(b"shell: word list is too long\r\n");
            self.last_status = 2;
            return true;
        }
        if select {
            return self.execute_select(program, node, &values);
        }
        if values.count == 0 {
            self.last_status = 0;
            return true;
        }
        self.loop_depth += 1;
        for value in values.words(0, values.count) {
            if !self.set_variable(name, value, false) {
                self.last_status = 1;
                break;
            }
            if !self.execute_list(program, node.child) {
                self.loop_depth -= 1;
                return false;
            }
            match self.flow {
                Flow::Normal => {}
                Flow::Break(1) => {
                    self.flow = Flow::Normal;
                    break;
                }
                Flow::Continue(1) => self.flow = Flow::Normal,
                _ => break,
            }
        }
        let flow = self.flow;
        self.loop_depth -= 1;
        self.flow = match flow {
            Flow::Break(count) if count > 1 => Flow::Break(count - 1),
            Flow::Continue(count) if count > 1 => Flow::Continue(count - 1),
            other => other,
        };
        true
    }

    fn execute_select(
        &mut self,
        program: &parse::Program,
        node: &parse::Node,
        values: &TokenList,
    ) -> bool {
        if values.count == 0 {
            self.last_status = 0;
            return true;
        }
        let source = program_source(program);
        let name = &source[node.aux_start as usize..node.aux_end as usize];
        let print_menu = || {
            for (index, value) in values.words(0, values.count).enumerate() {
                console::write_number(index as u64 + 1);
                console::write(b") ");
                console::write(value);
                console::write(b"\r\n");
            }
        };
        print_menu();
        self.loop_depth += 1;
        loop {
            let Some((reply, length)) = self.read_input_line(b"#? ") else {
                if self.last_status == 130 {
                    break;
                }
                self.last_status = 0;
                break;
            };
            let reply = trim_spaces(&reply[..length]);
            if reply.is_empty() {
                print_menu();
                continue;
            }
            let Some(choice) = parse_usize(reply) else {
                console::write(b"\x07");
                continue;
            };
            if choice == 0 || choice > values.count {
                console::write(b"\x07");
                continue;
            }
            let value = values.word(choice - 1).unwrap();
            if !self.set_variable(name, value, false) || !self.set_variable(b"REPLY", reply, false)
            {
                self.last_status = 1;
                break;
            }
            if !self.execute_list(program, node.child) {
                self.loop_depth -= 1;
                return false;
            }
            match self.flow {
                Flow::Normal => {}
                Flow::Break(1) => {
                    self.flow = Flow::Normal;
                    break;
                }
                Flow::Continue(1) => self.flow = Flow::Normal,
                _ => break,
            }
        }
        let flow = self.flow;
        self.loop_depth -= 1;
        self.flow = match flow {
            Flow::Break(count) if count > 1 => Flow::Break(count - 1),
            Flow::Continue(count) if count > 1 => Flow::Continue(count - 1),
            other => other,
        };
        true
    }

    fn execute_arithmetic_for(&mut self, program: &parse::Program, node: &parse::Node) -> bool {
        let source = program_source(program);
        let mut parts =
            source[node.third_start as usize..node.third_end as usize].split(|&byte| byte == b';');
        let Some(init) = parts.next() else {
            return true;
        };
        let Some(condition) = parts.next() else {
            return true;
        };
        let Some(update) = parts.next() else {
            return true;
        };
        if !trim_spaces(init).is_empty() && self.evaluate_arithmetic(init).is_none() {
            console::write(b"shell: invalid arithmetic expression\r\n");
            self.last_status = 1;
            return true;
        }
        self.loop_depth += 1;
        let mut iterated = false;
        let mut body_status = 0i64;
        loop {
            let ready = if trim_spaces(condition).is_empty() {
                true
            } else {
                match self.evaluate_arithmetic(condition) {
                    Some(value) => value != 0,
                    None => {
                        console::write(b"shell: invalid arithmetic expression\r\n");
                        self.last_status = 1;
                        self.loop_depth -= 1;
                        return true;
                    }
                }
            };
            if !ready {
                break;
            }
            iterated = true;
            if !self.execute_list(program, node.child) {
                self.loop_depth -= 1;
                return false;
            }
            if matches!(self.flow, Flow::Normal) {
                body_status = self.last_status;
            }
            match self.flow {
                Flow::Normal => {}
                Flow::Break(1) => {
                    self.flow = Flow::Normal;
                    break;
                }
                Flow::Continue(1) => self.flow = Flow::Normal,
                _ => break,
            }
            if !trim_spaces(update).is_empty() && self.evaluate_arithmetic(update).is_none() {
                console::write(b"shell: invalid arithmetic expression\r\n");
                self.last_status = 1;
                self.loop_depth -= 1;
                return true;
            }
        }
        let flow = self.flow;
        self.loop_depth -= 1;
        self.flow = match flow {
            Flow::Break(count) if count > 1 => Flow::Break(count - 1),
            Flow::Continue(count) if count > 1 => Flow::Continue(count - 1),
            other => other,
        };
        if matches!(self.flow, Flow::Normal) {
            self.last_status = if iterated { body_status } else { 0 };
        }
        true
    }

    fn execute_case(&mut self, program: &parse::Program, node: &parse::Node) -> bool {
        let source = program_source(program);
        let subject = &source[node.aux_start as usize..node.aux_end as usize];
        let subject_tokens = tokenize(subject);
        let mut expanded = [0u8; MAX_LINE_LENGTH];
        let length = expand_token(self, &subject_tokens, 0, &mut expanded);
        let value = &expanded[..length];
        let mut arm = node.child;
        while arm != u16::MAX {
            let Some(case_arm) = program.node(arm) else {
                break;
            };
            let patterns = &source[case_arm.start as usize..case_arm.end as usize];
            let pattern_tokens = tokenize(patterns);
            let mut matched = false;
            for pattern_index in 0..pattern_tokens.count {
                let pattern = pattern_tokens.word(pattern_index).unwrap();
                if pattern_tokens.quoted[pattern_index] {
                    matched |= pattern == value;
                } else {
                    matched |= pattern
                        .split(|&byte| byte == b'|')
                        .any(|pattern| wildcard_match(pattern, value));
                }
            }
            if matched {
                return self.execute_list(program, case_arm.child);
            }
            arm = case_arm.next;
        }
        self.last_status = 0;
        true
    }

    fn expand_word_list(&mut self, source: &[u8]) -> TokenList {
        let raw = tokenize(source);
        let mut expanded = TokenList::new();
        expanded.invalid = raw.invalid;
        for raw_index in 0..raw.count {
            let word = raw.word(raw_index).unwrap();
            let quoted = raw.quoted[raw_index];
            if word == b"$@" || word == b"${@}" {
                for position in 1..=self.current_frame().positional_count {
                    let value = self.positional(position).unwrap_or(b"");
                    if quoted {
                        if !expanded.push_word(value, true) {
                            expanded.invalid = true;
                            return expanded;
                        }
                    } else if !self.push_expanded_word(value, false, &mut expanded) {
                        expanded.invalid = true;
                        return expanded;
                    }
                }
                continue;
            }
            let mut bytes = [0u8; MAX_LINE_LENGTH];
            let length = expand_token(self, &raw, raw_index, &mut bytes);
            if !self.push_expanded_word(&bytes[..length], quoted, &mut expanded) {
                expanded.invalid = true;
                return expanded;
            }
        }
        expanded
    }

    fn push_expanded_word(&self, bytes: &[u8], quoted: bool, output: &mut TokenList) -> bool {
        if quoted {
            return output.push_word(bytes, true);
        }
        if bytes.is_empty() {
            return true;
        }
        let default_ifs = *b" \t\n";
        let mut stored_ifs = [0u8; 96];
        let ifs = if let Some(variable) = self.variable(b"IFS") {
            let length = variable.value.length;
            stored_ifs[..length].copy_from_slice(variable.value.as_slice());
            &stored_ifs[..length]
        } else {
            default_ifs.as_slice()
        };
        let whitespace = |byte: u8| matches!(byte, b' ' | b'\t' | b'\n') && ifs.contains(&byte);
        let separator = |byte: u8| ifs.contains(&byte);
        let mut position = 0usize;
        while position < bytes.len() {
            while position < bytes.len() && whitespace(bytes[position]) {
                position += 1;
            }
            if position == bytes.len() {
                break;
            }
            let start = position;
            while position < bytes.len() && !separator(bytes[position]) {
                position += 1;
            }
            let mut candidates = [[0u8; MAX_WORD_LENGTH]; MAX_WORDS];
            let count = expand_globs(self, &bytes[start..position], &mut candidates);
            for candidate in &candidates[..count] {
                let length = candidate
                    .iter()
                    .position(|byte| *byte == 0)
                    .unwrap_or(candidate.len());
                if !output.push_word(&candidate[..length], false) {
                    return false;
                }
            }
            if position == bytes.len() {
                break;
            }
            let delimiter = bytes[position];
            position += 1;
            if !whitespace(delimiter)
                && position < bytes.len()
                && separator(bytes[position])
                && !whitespace(bytes[position])
                && !output.push_word(b"", false)
            {
                return false;
            }
        }
        true
    }

    fn evaluate_arithmetic(&mut self, expression: &[u8]) -> Option<i64> {
        arithmetic::evaluate(expression, self)
    }

    fn expand_arithmetic_substitutions(
        &mut self,
        source: &[u8],
    ) -> Option<([u8; MAX_LINE_LENGTH], usize)> {
        let mut output = [0u8; MAX_LINE_LENGTH];
        let mut length = 0usize;
        let mut quote = 0u8;
        let mut index = 0usize;
        while index < source.len() {
            let byte = source[index];
            if byte == b'\\' && quote != b'\'' && index + 1 < source.len() {
                if !append_byte(&mut output, &mut length, byte)
                    || !append_byte(&mut output, &mut length, source[index + 1])
                {
                    return None;
                }
                index += 2;
                continue;
            }
            if (byte == b'\'' || byte == b'"') && quote == 0 {
                quote = byte;
            } else if byte == quote {
                quote = 0;
            }
            if quote != b'\'' && source[index..].starts_with(b"$((") {
                let mut cursor = index + 3;
                let mut depth = 2usize;
                while cursor < source.len() {
                    match source[cursor] {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    cursor += 1;
                }
                if cursor >= source.len() {
                    return None;
                }
                let Some(value) = self.evaluate_arithmetic(&source[index + 3..cursor - 1]) else {
                    console::write(b"shell: invalid arithmetic substitution\r\n");
                    self.last_status = 1;
                    return None;
                };
                let mut digits = [0u8; 32];
                let digits_length = format_decimal(value, &mut digits);
                if !append_bytes(&mut output, &mut length, &digits[..digits_length]) {
                    return None;
                }
                index = cursor + 1;
                continue;
            }
            if !append_byte(&mut output, &mut length, byte) {
                return None;
            }
            index += 1;
        }
        Some((output, length))
    }

    fn execute_simple(&mut self, line: &[u8]) -> bool {
        let line = trim_spaces(line);
        if line.is_empty() {
            self.last_status = 0;
            return true;
        }
        let Some((storage, length)) = self.expand_arithmetic_substitutions(line) else {
            if self.last_status == 0 {
                console::write(b"shell: arithmetic substitution is too long or invalid\r\n");
                self.last_status = 2;
            }
            return true;
        };
        let line = &storage[..length];
        if has_redirection(line) {
            console::write(b"shell: redirection is unavailable on the read-only filesystem\r\n");
            self.last_status = 1;
            return true;
        }
        let tokens = tokenize(line);
        if tokens.invalid {
            console::write(b"shell: invalid quoting or input is too long\r\n");
            self.last_status = 2;
            return true;
        }
        if self.options.nounset && token_has_unset_reference(self, &tokens) {
            console::write(b"shell: unset variable\r\n");
            self.last_status = 2;
            return true;
        }
        if let Some(first) = tokens.word(0) {
            if let Some((name, value)) = assignment_parts(first) {
                let mut expanded = [0u8; MAX_LINE_LENGTH];
                let length = expand_token_range(
                    self,
                    &tokens,
                    0,
                    first.len() - value.len(),
                    first.len(),
                    &mut expanded,
                );
                if name.ends_with(b"]") {
                    self.assign_array(name, &expanded[..length]);
                } else if !self.set_variable(name, &expanded[..length], false) {
                    console::write(b"shell: cannot assign variable\r\n");
                    self.last_status = 1;
                } else {
                    self.last_status = 0;
                }
                return true;
            }
        }
        if let Some(alias) = self.alias(tokens.word(0).unwrap_or(b"")) {
            if self.alias_depth == 16 {
                console::write(b"shell: alias expansion is too deep\r\n");
                self.last_status = 2;
                return true;
            }
            self.alias_depth += 1;
            let mut expanded = [0u8; MAX_LINE_LENGTH];
            let mut length = alias.value.length;
            expanded[..length].copy_from_slice(alias.value.as_slice());
            let arguments = &line[tokens.lengths[0]..];
            if !arguments.is_empty() {
                if length + arguments.len() >= MAX_LINE_LENGTH {
                    self.alias_depth -= 1;
                    self.last_status = 2;
                    return true;
                }
                expanded[length..length + arguments.len()].copy_from_slice(arguments);
                length += arguments.len();
            }
            let keep_running = self.execute_simple(&expanded[..length]);
            self.alias_depth -= 1;
            return keep_running;
        }
        if self.options.xtrace {
            console::write(b"+ ");
            console::write(line);
            console::write(b"\r\n");
        }
        self.execute_command(line)
    }

    fn launch_nano(&mut self, arguments: &[u8]) {
        let con_in = self
            .uefi_input
            .map_or(core::ptr::null_mut(), |input| input.as_ptr());
        let tokens = tokenize(arguments);
        if trim_spaces(arguments) == b"--help" {
            console::write(b"nano [FILE]: edit a VFS text file in memory (Ubuntu-style)\r\n");
            self.last_status = 0;
            return;
        }
        if tokens.count > 1 {
            console::write(b"nano: too many file arguments\r\n");
            self.last_status = 2;
            return;
        }
        let mut name_buffer = [0u8; 96];
        let mut name_length = 0usize;
        let mut data: Option<&'static [u8]> = None;
        if let Some(path) = tokens.word(0) {
            match resolve_path(self, path) {
                Some((resolved, length)) => {
                    let resolved = &resolved[..length];
                    name_length = resolved.len().min(name_buffer.len());
                    name_buffer[..name_length].copy_from_slice(&resolved[..name_length]);
                    if vfs::is_directory(resolved) {
                        print_path_error(b"nano", resolved, b"Is a directory");
                        self.last_status = 1;
                        return;
                    }
                    if let Some(content) = vfs::lookup(resolved) {
                        if is_binary(content) {
                            print_path_error(b"nano", resolved, b"binary file");
                            self.last_status = 1;
                            return;
                        }
                        data = Some(content);
                    }
                }
                None => {
                    name_length = path.len().min(name_buffer.len());
                    name_buffer[..name_length].copy_from_slice(&path[..name_length]);
                }
            }
        }
        if nano::run(con_in, &name_buffer[..name_length], data) {
            console::clear();
        }
        self.last_status = 0;
    }

    fn assign_array(&mut self, target: &[u8], value: &[u8]) {
        let Some((name, index)) = target
            .strip_suffix(b"]")
            .and_then(|target| target.rsplit_once(|&byte| byte == b'['))
        else {
            self.last_status = 2;
            return;
        };
        let Some(index) = parse_usize(index) else {
            self.last_status = 2;
            return;
        };
        if self.set_array_value(name, index, value) {
            self.last_status = 0;
        } else {
            console::write(b"shell: cannot assign array element\r\n");
            self.last_status = 1;
        }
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
        if is_builtin(name) && !self.bypass_builtin && !self.builtin_enabled(name) {
            console::write(b"shell: command not found: ");
            console::write(name);
            console::write(b"\r\n");
            self.last_status = 127;
            return true;
        }
        match name {
            b"" => self.last_status = 0,
            b"help" => {
                self.last_status = i64::from(!print_help_command(arguments));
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
            b"[[" => {
                let tokens = tokenize(arguments);
                let valid =
                    tokens.count >= 2 && tokens.word(tokens.count - 1) == Some(b"]]".as_slice());
                self.last_status = if valid {
                    i64::from(!conditional_tokens(self, &tokens, tokens.count - 1))
                } else {
                    console::write(b"[[: missing closing ]]\r\n");
                    2
                };
            }
            b"]]" => {
                console::write(b"shell: unexpected ]]\r\n");
                self.last_status = 2;
            }
            b"uname" => self.last_status = i64::from(!print_uname(arguments)),
            b"date" => self.last_status = i64::from(!print_date(arguments)),
            b"whoami" => {
                console::write(b"root\r\n");
                self.last_status = 0;
            }
            b"free" => self.last_status = i64::from(!print_free(arguments)),
            b"nano" => self.launch_nano(arguments),
            b"sleep" => self.last_status = i64::from(!sleep_command(arguments)),
            b"seq" => self.last_status = i64::from(!print_seq(arguments)),
            b"basename" => self.last_status = i64::from(!print_basename(arguments)),
            b"dirname" => self.last_status = i64::from(!print_dirname(arguments)),
            b"which" => self.last_status = i64::from(!print_which(self, arguments)),
            b"find" => self.last_status = i64::from(!print_find(self, arguments)),
            b"sort" => self.last_status = i64::from(!print_sort(self, arguments)),
            b"uniq" => self.last_status = i64::from(!print_uniq(self, arguments)),
            b"cut" => self.last_status = i64::from(!print_cut(self, arguments)),
            b"hostname" => {
                console::write(OS_NAME);
                console::write(b"\r\n");
                self.last_status = 0;
            }
            b"id" => {
                console::write(b"uid=0(root) gid=0(root) groups=0(root)\r\n");
                self.last_status = 0;
            }
            b"groups" => {
                console::write(b"root\r\n");
                self.last_status = 0;
            }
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
            b"set" => self.set_shell_options(arguments),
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
            b"fc" => self.fix_history(arguments),
            b"enable" => self.enable_builtins(arguments),
            b"builtin" => {
                let tokens = tokenize(arguments);
                if tokens.count == 0 {
                    console::write(b"builtin: missing command\r\n");
                    self.last_status = 2;
                } else if !is_builtin(tokens.word(0).unwrap_or(b"")) {
                    console::write(b"builtin: not a shell builtin\r\n");
                    self.last_status = 127;
                } else {
                    self.bypass_builtin = true;
                    let keep_running = self.execute_words(tokens.words(0, tokens.count));
                    self.bypass_builtin = false;
                    return keep_running;
                }
            }
            b"type" => {
                self.print_type(arguments);
            }
            b"command" => return self.execute_command_builtin(arguments),
            b"eval" => {
                let tokens = tokenize(arguments);
                return self.execute_words(tokens.words(0, tokens.count));
            }
            b"." | b"source" => return self.source_file(arguments),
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
                let start = usize::from(tokens.word(0) == Some(b"-p".as_slice()));
                if tokens.count == start {
                    console::write(b"time: missing command\r\n");
                    self.last_status = 2;
                } else if self.execute_words(tokens.words(start, tokens.count)) {
                    console::write(b"shell: time measurement is not available\r\n");
                } else {
                    return false;
                }
            }
            b"hash" => self.last_status = print_hash(arguments),
            b"install" => {
                if self.safe_mode {
                    console::write(b"install: disabled in LibraryOS Safe Mode\r\n");
                    self.last_status = 1;
                } else if trim_spaces(arguments) == b"--help" {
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
            b"update" => {
                let tokens = tokenize(arguments);
                if self.safe_mode {
                    console::write(b"update: disabled in LibraryOS Safe Mode\r\n");
                    self.last_status = 1;
                } else if tokens.word(0) == Some(b"--help".as_slice()) && tokens.count == 1 {
                    console::write(
                        b"update [PACKAGE]: compare the running version with a verified offline package\r\n",
                    );
                    self.last_status = 0;
                } else if tokens.count > 1 {
                    console::write(b"update: expected at most one package path\r\n");
                    self.last_status = 2;
                } else {
                    let path = tokens.word(0).unwrap_or(upgrade::DEFAULT_PACKAGE);
                    let Some((resolved, length)) = resolve_path(self, path) else {
                        console::write(b"update: invalid package path\r\n");
                        self.last_status = 2;
                        return true;
                    };
                    self.last_status = upgrade::check(&resolved[..length]);
                }
            }
            b"upgrade" => {
                let tokens = tokenize(arguments);
                if self.safe_mode {
                    console::write(b"upgrade: disabled in LibraryOS Safe Mode\r\n");
                    self.last_status = 1;
                } else if tokens.word(0) == Some(b"--help".as_slice()) && tokens.count == 1 {
                    console::write(
                        b"upgrade [PACKAGE]: format a separate LibraryOS EFI partition from a newer verified package\r\n",
                    );
                    self.last_status = 0;
                } else if tokens.count > 1 {
                    console::write(b"upgrade: expected at most one package path\r\n");
                    self.last_status = 2;
                } else {
                    let path = tokens.word(0).unwrap_or(upgrade::DEFAULT_PACKAGE);
                    let Some((resolved, length)) = resolve_path(self, path) else {
                        console::write(b"upgrade: invalid package path\r\n");
                        self.last_status = 2;
                        return true;
                    };
                    let Some(package) = vfs::lookup(&resolved[..length]) else {
                        console::write(b"upgrade: package not found: ");
                        console::write(&resolved[..length]);
                        console::write(b"\r\n");
                        self.last_status = 1;
                        return true;
                    };
                    self.last_status = upgrade::upgrade(
                        package,
                        self.uefi_input
                            .map_or(core::ptr::null_mut(), |input| input.as_ptr()),
                    );
                }
            }
            b"wifi" => {
                if self.safe_mode {
                    console::write(b"wifi: disabled in LibraryOS Safe Mode\r\n");
                    self.last_status = 1;
                    return true;
                }
                let tokens = tokenize(arguments);
                self.last_status = match (tokens.word(0), tokens.count) {
                    (None, 0) => wifi::status(),
                    (Some(command), 1) => match command {
                        b"status" => wifi::status(),
                        b"scan" => wifi::scan(),
                        b"disconnect" => wifi::disconnect(),
                        b"--help" | b"help" => {
                            console::write(
                                b"wifi [status|scan|connect SSID|disconnect]: manage UEFI WiFi2 in live mode\r\n",
                            );
                            0
                        }
                        _ => {
                            console::write(
                                b"wifi: usage: wifi [status|scan|connect SSID|disconnect]\r\n",
                            );
                            2
                        }
                    },
                    (Some(b"connect"), 2) => wifi::connect(tokens.word(1).unwrap_or(b"")),
                    _ => {
                        console::write(
                            b"wifi: usage: wifi [status|scan|connect SSID|disconnect]\r\n",
                        );
                        2
                    }
                };
            }
            b"dhcp" => {
                let argument = trim_spaces(arguments);
                if self.safe_mode {
                    console::write(b"dhcp: disabled in LibraryOS Safe Mode\r\n");
                    self.last_status = 1;
                } else if argument == b"--help" || argument == b"help" {
                    console::write(b"dhcp: acquire an IPv4 lease with UEFI DHCP4 in live mode\r\n");
                    self.last_status = 0;
                } else if !argument.is_empty() {
                    console::write(b"dhcp: usage: dhcp [--help]\r\n");
                    self.last_status = 2;
                } else {
                    self.last_status = net::dhcp_command();
                }
            }
            b"ssh" => {
                let argument = trim_spaces(arguments);
                if self.safe_mode {
                    console::write(b"ssh: disabled in LibraryOS Safe Mode\r\n");
                    self.last_status = 1;
                } else if argument == b"--help" || argument == b"help" {
                    console::write(b"ssh: connect to a host with SSH-2.0\r\n");
                    console::write(b"usage: ssh [user@]host[:port]\r\n");
                    self.last_status = 0;
                } else {
                    self.last_status = ssh::ssh_command(argument, self.uefi_input);
                }
            }
            b"run-init" => {
                if self.safe_mode {
                    console::write(b"run-init: disabled in LibraryOS Safe Mode\r\n");
                    self.last_status = 1;
                } else if !trim_spaces(arguments).is_empty() {
                    console::write(b"run-init: this command takes no arguments\r\n");
                    self.last_status = 2;
                } else {
                    console::write(b"LibraryOS: leaving live shell and starting kernel mode\r\n");
                    self.last_status = 0;
                    self.start_kernel = true;
                    return false;
                }
            }
            b"safe_mode" => {
                let argument = trim_spaces(arguments);
                if argument == b"--help" {
                    console::write(
                        b"safe_mode: reboot into low-memory ASCII Safe Mode (shell only, no kernel)\r\n",
                    );
                    self.last_status = 0;
                } else if !argument.is_empty() {
                    console::write(b"safe_mode: this command takes no arguments\r\n");
                    self.last_status = 2;
                } else if !self.live {
                    console::write(b"safe_mode: only available in the live UEFI shell\r\n");
                    self.last_status = 1;
                } else if self.safe_mode {
                    console::write(b"safe_mode: already in Safe Mode; reboot to leave\r\n");
                    self.last_status = 0;
                } else {
                    console::write(
                        b"LibraryOS: rebooting into Safe Mode (low memory, ASCII shell only)\r\n",
                    );
                    match unsafe { uefi::reboot_into_safe_mode() } {
                        Ok(()) => {
                            self.last_status = 0;
                            return false;
                        }
                        Err(()) => {
                            console::write(b"safe_mode: cannot write the boot flag to NVRAM\r\n");
                            self.last_status = 1;
                        }
                    }
                }
            }
            b"jobs" | b"fg" | b"bg" | b"wait" | b"disown" | b"suspend" | b"coproc" => {
                console::write(b"shell: no jobs in the single-process kernel\r\n");
                self.last_status = 1;
            }
            b"kill" => {
                if trim_spaces(arguments) == b"-l" {
                    console::write(b"EXIT HUP INT QUIT KILL TERM\r\n");
                    self.last_status = 0;
                } else {
                    console::write(b"shell: no jobs to signal\r\n");
                    self.last_status = 1;
                }
            }
            b"exit" | b"logout" => {
                let value = trim_spaces(arguments);
                let status = if value.is_empty() {
                    self.last_status
                } else if let Some(status) = parse_i64(value) {
                    status
                } else {
                    console::write(b"exit: numeric argument required\r\n");
                    self.last_status = 2;
                    return true;
                };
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
                console::write(b"shell: incomplete or unexpected compound command\r\n");
                self.last_status = 2;
            }
            b"break" => self.break_loop(arguments),
            b"continue" => self.continue_loop(arguments),
            b"return" => self.return_function(arguments),
            b"shift" => self.shift_arguments(arguments),
            b"getopts" => self.getopts(arguments),
            b"mapfile" | b"readarray" => self.map_file(arguments),
            b"local" => self.local_variables(arguments),
            b"caller" => self.print_caller(arguments),
            b"trap" => self.trap_command(arguments),
            b"shopt" => self.shopt_command(arguments),
            b"complete" => self.complete_command(arguments),
            b"compgen" => self.compgen_command(arguments),
            b"compopt" => self.compopt_command(arguments),
            b"bind" => {
                console::write(b"bind: no readline keymap engine is available\r\n");
                self.last_status = 2;
            }
            b"mkdir" | b"rmdir" | b"rm" | b"touch" | b"cp" | b"mv" | b"ln" | b"chmod"
            | b"chown" | b"dd" | b"tee" => {
                console::write(b"shell: the boot filesystem is read-only\r\n");
                self.last_status = 1;
            }
            _ => {
                if let Some(index) = self.function_index(name) {
                    let mut body = [0u8; MAX_FUNCTION_LENGTH];
                    let mut name_bytes = [0u8; 32];
                    let body_length = self.functions[index].body_length;
                    let name_length = self.functions[index].name_length;
                    body[..body_length].copy_from_slice(&self.functions[index].body[..body_length]);
                    name_bytes[..name_length]
                        .copy_from_slice(&self.functions[index].name[..name_length]);
                    let call = self.expand_word_list(line);
                    if !self.push_function_frame(&name_bytes[..name_length], &call, 1) {
                        console::write(b"shell: function call stack is full\r\n");
                        self.last_status = 1;
                        return true;
                    }
                    let caller_loop_depth = self.loop_depth;
                    self.loop_depth = 0;
                    let keep_running = self.execute_script(&body[..body_length]);
                    let flow = self.flow;
                    self.pop_function_frame();
                    self.loop_depth = caller_loop_depth;
                    self.flow = if flow == Flow::Return {
                        Flow::Normal
                    } else {
                        flow
                    };
                    return keep_running;
                } else {
                    console::write(b"shell: command not found: ");
                    console::write(name);
                    console::write(b"\r\n");
                    self.last_status = 127;
                }
            }
        }
        true
    }

    fn execute_words<'a>(&mut self, words: impl Iterator<Item = &'a [u8]>) -> bool {
        let mut line = [0u8; MAX_LINE_LENGTH];
        let mut length = 0usize;
        for word in words {
            if length + word.len() + 1 >= MAX_LINE_LENGTH {
                console::write(b"shell: command is too long\r\n");
                self.last_status = 2;
                return true;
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

    fn set_shell_options(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            self.print_variables();
            self.print_options();
            self.last_status = 0;
            return;
        }
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            if word == b"--" {
                index += 1;
                break;
            }
            if word == b"-o" || word == b"+o" {
                let enabled = word == b"-o";
                if let Some(name) = tokens.word(index + 1) {
                    if !self.set_option(name, enabled) {
                        console::write(b"set: invalid option\r\n");
                        self.last_status = 2;
                        return;
                    }
                    index += 2;
                    continue;
                }
                self.print_options();
                index += 1;
                continue;
            }
            if word.len() > 1 && (word[0] == b'-' || word[0] == b'+') {
                let enabled = word[0] == b'-';
                for option in &word[1..] {
                    let name = match option {
                        b'a' => b"-a".as_slice(),
                        b'e' => b"-e".as_slice(),
                        b'u' => b"-u".as_slice(),
                        b'x' => b"-x".as_slice(),
                        b'C' => b"-C".as_slice(),
                        _ => {
                            console::write(b"set: unsupported option\r\n");
                            self.last_status = 2;
                            return;
                        }
                    };
                    if !self.set_option(name, enabled) {
                        self.last_status = 2;
                        return;
                    }
                }
                index += 1;
                continue;
            }
            break;
        }
        if index == tokens.count && tokens.word(0) != Some(b"--".as_slice()) {
            self.last_status = 0;
        } else if !self.set_positionals(&tokens, index) {
            console::write(b"set: too many positional parameters\r\n");
            self.last_status = 2;
        } else {
            self.last_status = 0;
        }
    }

    fn print_options(&self) {
        for (name, enabled) in [
            (b"allexport".as_slice(), self.options.allexport),
            (b"errexit", self.options.errexit),
            (b"nounset", self.options.nounset),
            (b"xtrace", self.options.xtrace),
            (b"noclobber", self.options.noclobber),
            (b"nullglob", self.options.nullglob),
        ] {
            console::write(name);
            console::write(if enabled { b"\ton\r\n" } else { b"\toff\r\n" });
        }
    }

    fn enable_builtins(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut enabled = true;
        let mut enable_all = false;
        let mut index = 0usize;
        if tokens.word(0) == Some(b"-n".as_slice()) {
            enabled = false;
            index = 1;
        } else if tokens.word(0) == Some(b"-a".as_slice()) {
            enable_all = true;
            index = 1;
        } else if tokens.word(0) == Some(b"-f".as_slice()) {
            console::write(b"enable: dynamic builtin loading is not available\r\n");
            self.last_status = 2;
            return;
        }
        if enable_all {
            for name in BUILTIN_NAMES {
                if !self.set_builtin_enabled(name, true) {
                    self.last_status = 1;
                    return;
                }
            }
            self.last_status = 0;
            return;
        }
        if tokens.count == index {
            for name in BUILTIN_NAMES {
                console::write(b"enable ");
                console::write(name);
                console::write(if self.builtin_enabled(name) {
                    b"\r\n"
                } else {
                    b" -n\r\n"
                });
            }
            self.last_status = 0;
            return;
        }
        for name in tokens.words(index, tokens.count) {
            if !self.set_builtin_enabled(name, enabled) {
                console::write(b"enable: not a shell builtin\r\n");
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn history_entry(&self, position: usize) -> Option<&[u8]> {
        if position == 0 || position > self.history_count {
            return None;
        }
        let index = self.history_index(position - 1);
        Some(&self.history[index][..self.history_lengths[index]])
    }

    fn fix_history(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut list = tokens.count == 0;
        let mut substitute = false;
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            match word {
                b"-l" => {
                    list = true;
                    index += 1;
                }
                b"-s" => {
                    substitute = true;
                    list = false;
                    index += 1;
                }
                b"-e" => {
                    console::write(b"fc: external editors are not available\r\n");
                    self.last_status = 2;
                    return;
                }
                _ => break,
            }
        }
        if list {
            let count = self.history_count;
            let first = tokens
                .word(index)
                .and_then(history_number)
                .unwrap_or(count.saturating_sub(15).max(1));
            let last = tokens
                .word(index + 1)
                .and_then(history_number)
                .unwrap_or(count);
            if first == 0 || last == 0 || first > count || last > count || first > last {
                console::write(b"fc: history specification out of range\r\n");
                self.last_status = 1;
                return;
            }
            for position in first..=last {
                if let Some(entry) = self.history_entry(position) {
                    console::write_number(position as u64);
                    console::write(b"\t");
                    console::write(entry);
                    console::write(b"\r\n");
                }
            }
            self.last_status = 0;
            return;
        }
        if substitute {
            let mut entry = [0u8; MAX_LINE_LENGTH];
            let mut length = 0usize;
            if let Some(specification) = tokens.word(index) {
                if let Some((old, new)) = specification.split_once(|&byte| byte == b'=') {
                    if old.is_empty() {
                        console::write(b"fc: empty search string\r\n");
                        self.last_status = 2;
                        return;
                    }
                    let position = tokens.word(index + 1).and_then(history_number).unwrap_or(1);
                    let Some(source) =
                        self.history_entry(self.history_count.saturating_sub(position - 1))
                    else {
                        console::write(b"fc: history specification out of range\r\n");
                        self.last_status = 1;
                        return;
                    };
                    let mut replaced = false;
                    for &byte in source {
                        if !replaced && byte == old[0] {
                            if !append_bytes(&mut entry, &mut length, new) {
                                break;
                            }
                            replaced = true;
                        } else if !append_byte(&mut entry, &mut length, byte) {
                            break;
                        }
                    }
                } else if let Some(position) = history_number(specification) {
                    let Some(source) = self.history_entry(position) else {
                        console::write(b"fc: history specification out of range\r\n");
                        self.last_status = 1;
                        return;
                    };
                    entry[..source.len()].copy_from_slice(source);
                    length = source.len();
                } else {
                    entry[..specification.len()].copy_from_slice(specification);
                    length = specification.len();
                }
            } else {
                let Some(source) = self.history_entry(self.history_count) else {
                    console::write(b"fc: history is empty\r\n");
                    self.last_status = 1;
                    return;
                };
                entry[..source.len()].copy_from_slice(source);
                length = source.len();
            }
            console::write(&entry[..length]);
            console::write(b"\r\n");
            let _ = self.execute_line(&entry[..length]);
            return;
        }
        console::write(b"fc: use -l to list or -s to re-execute history\r\n");
        self.last_status = 2;
    }

    fn break_loop(&mut self, arguments: &[u8]) {
        let value = trim_spaces(arguments);
        let count = if value.is_empty() {
            1
        } else if let Some(count) = parse_usize(value) {
            count.min(self.loop_depth)
        } else {
            console::write(b"break: numeric argument required\r\n");
            self.last_status = 2;
            return;
        };
        if self.loop_depth == 0 || count == 0 {
            console::write(b"break: only meaningful inside a loop\r\n");
            self.last_status = 1;
        } else {
            self.flow = Flow::Break(count);
            self.last_status = 0;
        }
    }

    fn continue_loop(&mut self, arguments: &[u8]) {
        let value = trim_spaces(arguments);
        let count = if value.is_empty() {
            1
        } else if let Some(count) = parse_usize(value) {
            count.min(self.loop_depth)
        } else {
            console::write(b"continue: numeric argument required\r\n");
            self.last_status = 2;
            return;
        };
        if self.loop_depth == 0 || count == 0 {
            console::write(b"continue: only meaningful inside a loop\r\n");
            self.last_status = 1;
        } else {
            self.flow = Flow::Continue(count);
            self.last_status = 0;
        }
    }

    fn return_function(&mut self, arguments: &[u8]) {
        if self.frame_count <= 1 && self.source_depth == 0 {
            console::write(b"return: can only return from a function or sourced file\r\n");
            self.last_status = 1;
            return;
        }
        let value = trim_spaces(arguments);
        let status = if value.is_empty() {
            self.last_status
        } else if let Some(status) = parse_i64(value) {
            status
        } else {
            console::write(b"return: numeric argument required\r\n");
            self.last_status = 2;
            return;
        };
        self.last_status = status;
        self.flow = Flow::Return;
    }

    fn shift_arguments(&mut self, arguments: &[u8]) {
        let value = trim_spaces(arguments);
        let count = if value.is_empty() {
            1
        } else if let Some(count) = parse_usize(value) {
            count
        } else {
            console::write(b"shift: numeric argument required\r\n");
            self.last_status = 2;
            return;
        };
        if self.shift_positionals(count) {
            self.last_status = 0;
        } else {
            console::write(b"shift: shift count out of range\r\n");
            self.last_status = 1;
        }
    }

    fn getopts(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let Some(optstring) = tokens.word(0) else {
            console::write(b"getopts: missing option string\r\n");
            self.last_status = 2;
            return;
        };
        let Some(name) = tokens.word(1) else {
            console::write(b"getopts: missing variable name\r\n");
            self.last_status = 2;
            return;
        };
        if !valid_name(name) {
            console::write(b"getopts: invalid variable name\r\n");
            self.last_status = 2;
            return;
        }
        let explicit = tokens.count > 2;
        let argument_count = if explicit {
            tokens.count - 2
        } else {
            self.current_frame().positional_count
        };
        let silent = optstring.first() == Some(&b':');
        let search_start = usize::from(silent);
        loop {
            let optind = self.current_frame().optind;
            if optind > argument_count {
                self.last_status = 1;
                return;
            }
            let source = if explicit {
                tokens.word(optind + 1).unwrap_or(b"")
            } else {
                self.positional(optind).unwrap_or(b"")
            };
            let mut argument = [0u8; MAX_WORD_LENGTH];
            let argument_length = source.len();
            argument[..argument_length].copy_from_slice(source);
            let mut cluster = self.current_frame().cluster;
            if cluster >= argument_length {
                self.current_frame_mut().optind = optind + 1;
                self.current_frame_mut().cluster = 1;
                continue;
            }
            if argument[..argument_length] == *b"--" {
                self.current_frame_mut().optind = optind + 1;
                self.current_frame_mut().cluster = 1;
                self.set_optind(optind + 1);
                self.last_status = 1;
                return;
            }
            if argument[0] != b'-' || argument_length == 1 {
                self.last_status = 1;
                return;
            }
            let option = argument[cluster];
            cluster += 1;
            let position = optstring[search_start..]
                .iter()
                .position(|byte| *byte == option)
                .map(|position| position + search_start);
            if position.is_none() || option == b':' {
                self.set_variable(name, b"?", false);
                self.set_variable(
                    b"OPTARG",
                    if silent {
                        &argument[cluster - 1..cluster]
                    } else {
                        b""
                    },
                    false,
                );
                if !silent {
                    console::write(b"getopts: illegal option -- ");
                    console::write(&[option]);
                    console::write(b"\r\n");
                }
                self.finish_getopts(optind, cluster, argument_length);
                self.last_status = 0;
                return;
            }
            let requires_argument = optstring.get(position.unwrap_or(0) + 1) == Some(&b':');
            if requires_argument {
                if cluster < argument_length {
                    self.set_variable(name, &[option], false);
                    self.set_variable(b"OPTARG", &argument[cluster..argument_length], false);
                    self.finish_getopts(optind + 1, 1, 0);
                } else if optind < argument_count {
                    let next = if explicit {
                        tokens.word(optind + 2).unwrap_or(b"")
                    } else {
                        self.positional(optind + 1).unwrap_or(b"")
                    };
                    let mut stored = [0u8; MAX_WORD_LENGTH];
                    let next_length = next.len();
                    stored[..next_length].copy_from_slice(next);
                    self.set_variable(name, &[option], false);
                    self.set_variable(b"OPTARG", &stored[..next_length], false);
                    self.finish_getopts(optind + 2, 1, 0);
                } else {
                    let option_bytes = [option];
                    self.set_variable(
                        name,
                        if silent {
                            b":".as_slice()
                        } else {
                            b"?".as_slice()
                        },
                        false,
                    );
                    self.set_variable(
                        b"OPTARG",
                        if silent { option_bytes.as_slice() } else { b"" },
                        false,
                    );
                    if !silent {
                        console::write(b"getopts: option requires an argument -- ");
                        console::write(&[option]);
                        console::write(b"\r\n");
                    }
                    self.finish_getopts(optind + 1, 1, 0);
                }
            } else {
                self.set_variable(name, &[option], false);
                self.set_variable(b"OPTARG", b"", false);
                self.finish_getopts(optind, cluster, argument_length);
            }
            self.last_status = 0;
            return;
        }
    }

    fn finish_getopts(&mut self, optind: usize, cluster: usize, argument_length: usize) {
        let next = if argument_length != 0 && cluster >= argument_length {
            optind + 1
        } else {
            optind
        };
        self.current_frame_mut().optind = next;
        self.current_frame_mut().cluster = if argument_length != 0 && cluster < argument_length {
            cluster
        } else {
            1
        };
        self.set_optind(next);
    }

    fn set_optind(&mut self, value: usize) {
        let mut digits = [0u8; 32];
        let length = format_decimal(value as i64, &mut digits);
        self.set_variable(b"OPTIND", &digits[..length], false);
    }

    fn sync_optind(&mut self, value: &[u8]) {
        if let Some(value) = parse_usize(value) {
            let frame = self.current_frame_mut();
            frame.optind = value.max(1);
            frame.cluster = 1;
        }
    }

    fn local_variables(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            self.print_variables();
            self.last_status = 0;
            return;
        }
        for index in 0..tokens.count {
            let word = tokens.word(index).unwrap_or(b"");
            if word.starts_with(b"-") {
                continue;
            }
            let (name, value) = match word.split_once(|&byte| byte == b'=') {
                Some((name, value)) => (name, value),
                None => (word, b"".as_slice()),
            };
            let mut expanded = [0u8; MAX_LINE_LENGTH];
            let length = expand_token_range(
                self,
                &tokens,
                index,
                word.len() - value.len(),
                word.len(),
                &mut expanded,
            );
            if !self.set_local_variable(name, &expanded[..length], false) {
                console::write(b"local: cannot create local variable\r\n");
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn print_caller(&mut self, arguments: &[u8]) {
        if self.frame_count <= 1 {
            console::write(b"caller: no active function\r\n");
            self.last_status = 1;
            return;
        }
        let _ = arguments;
        console::write_number((self.frame_count - 1) as u64);
        console::write(b" ");
        console::write(&self.current_frame().name[..self.current_frame().name_length]);
        console::write(b"\r\n");
        self.last_status = 0;
    }

    fn trap_command(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 || tokens.word(0) == Some(b"-p".as_slice()) {
            for trap in &self.traps[..self.trap_count] {
                console::write(b"trap -- '");
                console::write(trap.action.as_slice());
                console::write(b"' ");
                console::write(&trap.name[..trap.name_length]);
                console::write(b"\r\n");
            }
            self.last_status = 0;
            return;
        }
        if tokens.word(0) == Some(b"-l".as_slice()) {
            console::write(b"EXIT ERR DEBUG RETURN HUP INT QUIT KILL TERM\r\n");
            self.last_status = 0;
            return;
        }
        let action = tokens.word(0).unwrap_or(b"");
        for name in tokens.words(1, tokens.count) {
            let existing = self.traps[..self.trap_count]
                .iter()
                .position(|trap| &trap.name[..trap.name_length] == name);
            if action == b"-" {
                if let Some(index) = existing {
                    for next in index + 1..self.trap_count {
                        self.traps[next - 1] = self.traps[next];
                    }
                    self.trap_count -= 1;
                }
                continue;
            }
            if name.len() > 16 || StoredText::from_bytes(action).is_none() {
                self.last_status = 2;
                return;
            }
            let trap = Trap {
                name: [0; 16],
                name_length: name.len(),
                action: StoredText::from_bytes(action).unwrap(),
            };
            let mut trap = trap;
            trap.name[..name.len()].copy_from_slice(name);
            if let Some(index) = existing {
                self.traps[index] = trap;
            } else if self.trap_count < MAX_TRAPS {
                self.traps[self.trap_count] = trap;
                self.trap_count += 1;
            } else {
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn shopt_command(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut enabled = true;
        let mut quiet = false;
        let mut mutating = false;
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            match word {
                b"-s" => {
                    enabled = true;
                    mutating = true;
                    index += 1;
                }
                b"-u" => {
                    enabled = false;
                    mutating = true;
                    index += 1;
                }
                b"-q" => {
                    quiet = true;
                    index += 1;
                }
                b"-p" => index += 1,
                _ => break,
            }
        }
        if tokens.count == index {
            for name in [
                b"allexport".as_slice(),
                b"errexit",
                b"nounset",
                b"xtrace",
                b"noclobber",
                b"nullglob",
            ] {
                if !quiet {
                    console::write(b"shopt -");
                    console::write(if self.option(name).unwrap_or(false) {
                        b"s "
                    } else {
                        b"u "
                    });
                    console::write(name);
                    console::write(b"\r\n");
                }
            }
            self.last_status = 0;
            return;
        }
        let mut status = 0i64;
        for name in tokens.words(index, tokens.count) {
            let Some(current) = self.option(name) else {
                console::write(b"shopt: invalid option\r\n");
                self.last_status = 2;
                return;
            };
            if !mutating {
                if !quiet {
                    console::write(name);
                    console::write(if current { b"\ton\r\n" } else { b"\toff\r\n" });
                } else if current != enabled {
                    status = 1;
                }
                continue;
            }
            self.set_option(name, enabled);
        }
        self.last_status = status;
    }

    fn map_file(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut strip = false;
        let mut delimiter = b'\n';
        let mut count = MAX_ARRAY_VALUES;
        let mut origin = 0usize;
        let mut skip = 0usize;
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            match word {
                b"-t" => {
                    strip = true;
                    index += 1;
                }
                b"-d" => {
                    let Some(value) = tokens.word(index + 1).and_then(|word| word.first()) else {
                        console::write(b"mapfile: missing delimiter\r\n");
                        self.last_status = 2;
                        return;
                    };
                    delimiter = *value;
                    index += 2;
                }
                b"-n" => {
                    let Some(value) = tokens.word(index + 1).and_then(parse_usize) else {
                        console::write(b"mapfile: invalid count\r\n");
                        self.last_status = 2;
                        return;
                    };
                    count = value;
                    index += 2;
                }
                b"-O" => {
                    let Some(value) = tokens.word(index + 1).and_then(parse_usize) else {
                        console::write(b"mapfile: invalid origin\r\n");
                        self.last_status = 2;
                        return;
                    };
                    origin = value;
                    index += 2;
                }
                b"-s" => {
                    let Some(value) = tokens.word(index + 1).and_then(parse_usize) else {
                        console::write(b"mapfile: invalid skip count\r\n");
                        self.last_status = 2;
                        return;
                    };
                    skip = value;
                    index += 2;
                }
                b"-u" => {
                    if tokens.word(index + 1) != Some(b"0".as_slice()) {
                        console::write(b"mapfile: only stdin is available\r\n");
                        self.last_status = 2;
                        return;
                    }
                    index += 2;
                }
                b"-C" | b"-c" => {
                    console::write(b"mapfile: callbacks are not available\r\n");
                    self.last_status = 2;
                    return;
                }
                _ => break,
            }
        }
        let Some(name) = tokens.word(index) else {
            console::write(b"mapfile: missing array name\r\n");
            self.last_status = 2;
            return;
        };
        if origin >= MAX_ARRAY_VALUES || !self.ensure_array(name) {
            console::write(b"mapfile: cannot create array\r\n");
            self.last_status = 1;
            return;
        }
        let path = tokens.word(index + 1);
        let mut input = [0u8; MAX_SCRIPT_LENGTH];
        let input_length = if let Some(path) = path {
            let Some((resolved, length)) = resolve_path(self, path) else {
                print_path_error(b"mapfile", path, b"No such file or directory");
                self.last_status = 1;
                return;
            };
            let Some(data) = vfs::lookup(&resolved[..length]) else {
                print_path_error(b"mapfile", path, b"No such file or directory");
                self.last_status = 1;
                return;
            };
            if data.len() > input.len() {
                console::write(b"mapfile: input too long\r\n");
                self.last_status = 2;
                return;
            }
            input[..data.len()].copy_from_slice(data);
            data.len()
        } else {
            self.read_script_input(&mut input)
        };
        let array = self.array_mut(name).unwrap();
        array.values = [StoredText::EMPTY; MAX_ARRAY_VALUES];
        array.present = [false; MAX_ARRAY_VALUES];
        array.value_count = 0;
        let mut position = 0usize;
        let mut skipped = 0usize;
        let mut stored = 0usize;
        while position < input_length && stored < count {
            let remaining = &input[position..input_length];
            let Some(relative) = remaining.iter().position(|byte| *byte == delimiter) else {
                if skipped >= skip {
                    let value = if strip {
                        remaining.strip_suffix(b"\r").unwrap_or(remaining)
                    } else {
                        remaining
                    };
                    if origin + stored < MAX_ARRAY_VALUES {
                        array.values[origin + stored] =
                            StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY);
                        array.present[origin + stored] = true;
                        array.value_count = array.value_count.max(origin + stored + 1);
                    }
                }
                break;
            };
            let value = &remaining[..relative];
            position += relative + 1;
            if skipped < skip {
                skipped += 1;
                continue;
            }
            let value = if strip {
                value.strip_suffix(b"\r").unwrap_or(value)
            } else {
                value
            };
            if origin + stored < MAX_ARRAY_VALUES {
                array.values[origin + stored] =
                    StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY);
                array.present[origin + stored] = true;
                array.value_count = array.value_count.max(origin + stored + 1);
            }
            stored += 1;
        }
        self.last_status = 0;
    }

    fn read_script_input(&mut self, output: &mut [u8; MAX_SCRIPT_LENGTH]) -> usize {
        let mut keyboard = keyboard::Keyboard::new();
        if self.uefi_input.is_none() {
            keyboard.init();
        }
        let mut length = 0usize;
        loop {
            let byte = if let Some(protocol) = self.uefi_input {
                keyboard
                    .poll_uefi(protocol.as_ptr())
                    .or_else(console::serial_read_byte)
            } else {
                keyboard.poll().or_else(console::serial_read_byte)
            };
            let Some(byte) = byte else {
                unsafe { x86_64::pause() };
                continue;
            };
            match byte {
                4 => break,
                3 => {
                    console::write(b"^C\r\n");
                    self.last_status = 130;
                    break;
                }
                b'\r' | b'\n' => {
                    if length < output.len() {
                        output[length] = b'\n';
                        length += 1;
                    }
                    console::write(b"\r\n");
                }
                8 | 127 => {
                    if length != 0 {
                        length -= 1;
                        console::write(b"\x08 \x08");
                    }
                }
                32..=126 if length < output.len() => {
                    output[length] = byte;
                    length += 1;
                    console::write(&[byte]);
                }
                _ => {}
            }
        }
        length
    }

    fn completion_index(&self, name: &[u8]) -> Option<usize> {
        self.completions[..self.completion_count]
            .iter()
            .position(|completion| {
                completion.name_length == name.len()
                    && completion.name[..completion.name_length] == *name
            })
    }

    fn remove_completion(&mut self, name: &[u8]) -> bool {
        let Some(index) = self.completion_index(name) else {
            return false;
        };
        for next in index + 1..self.completion_count {
            self.completions[next - 1] = self.completions[next];
        }
        self.completion_count -= 1;
        true
    }

    fn print_completion(&self, completion: &Completion) {
        console::write(b"complete ");
        if !completion.wordlist.as_slice().is_empty() {
            console::write(b"-W '");
            console::write(completion.wordlist.as_slice());
            console::write(b"' ");
        }
        if completion.action != 0 {
            console::write(b"-A ");
            console::write(&[completion.action]);
            console::write(b" ");
        }
        if !completion.prefix.as_slice().is_empty() {
            console::write(b"-P '");
            console::write(completion.prefix.as_slice());
            console::write(b"' ");
        }
        if !completion.suffix.as_slice().is_empty() {
            console::write(b"-S '");
            console::write(completion.suffix.as_slice());
            console::write(b"' ");
        }
        console::write(&completion.name[..completion.name_length]);
        console::write(b"\r\n");
    }

    fn complete_command(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            for completion in &self.completions[..self.completion_count] {
                self.print_completion(completion);
            }
            self.last_status = 0;
            return;
        }
        let mut remove = false;
        let mut print = false;
        let mut wordlist = StoredText::EMPTY;
        let mut action = 0u8;
        let mut prefix = StoredText::EMPTY;
        let mut suffix = StoredText::EMPTY;
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            match word {
                b"-r" => {
                    remove = true;
                    index += 1;
                }
                b"-p" => {
                    print = true;
                    index += 1;
                }
                b"-W" | b"-A" | b"-P" | b"-S" | b"-G" | b"-X" | b"-F" | b"-C" => {
                    let Some(value) = tokens.word(index + 1) else {
                        console::write(b"complete: missing option argument\r\n");
                        self.last_status = 2;
                        return;
                    };
                    match word {
                        b"-W" | b"-G" => {
                            wordlist = StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY)
                        }
                        b"-A" => action = value.first().copied().unwrap_or(0),
                        b"-P" => {
                            prefix = StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY)
                        }
                        b"-S" => {
                            suffix = StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY)
                        }
                        _ => {}
                    }
                    index += 2;
                }
                _ if word.starts_with(b"-") => index += 1,
                _ => break,
            }
        }
        if tokens.count == index {
            console::write(b"complete: missing command name\r\n");
            self.last_status = 2;
            return;
        }
        for name in tokens.words(index, tokens.count) {
            if remove {
                if !self.remove_completion(name) {
                    self.last_status = 1;
                    return;
                }
                continue;
            }
            if print {
                if let Some(index) = self.completion_index(name) {
                    self.print_completion(&self.completions[index]);
                } else {
                    self.last_status = 1;
                    return;
                }
                continue;
            }
            if name.len() > 32 {
                self.last_status = 2;
                return;
            }
            let completion = Completion {
                name: [0; 32],
                name_length: name.len(),
                wordlist,
                action,
                prefix,
                suffix,
            };
            let mut completion = completion;
            completion.name[..name.len()].copy_from_slice(name);
            if let Some(index) = self.completion_index(name) {
                self.completions[index] = completion;
            } else if self.completion_count < MAX_COMPLETIONS {
                self.completions[self.completion_count] = completion;
                self.completion_count += 1;
            } else {
                self.last_status = 1;
                return;
            }
        }
        self.last_status = 0;
    }

    fn compopt_command(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            for completion in &self.completions[..self.completion_count] {
                self.print_completion(completion);
            }
            self.last_status = 0;
            return;
        }
        let mut wordlist = None;
        let mut action = None;
        let mut prefix = None;
        let mut suffix = None;
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            match word {
                b"-W" | b"-A" | b"-P" | b"-S" => {
                    let Some(value) = tokens.word(index + 1) else {
                        self.last_status = 2;
                        return;
                    };
                    match word {
                        b"-W" => wordlist = StoredText::from_bytes(value),
                        b"-A" => action = value.first().copied(),
                        b"-P" => prefix = StoredText::from_bytes(value),
                        b"-S" => suffix = StoredText::from_bytes(value),
                        _ => {}
                    }
                    index += 2;
                }
                b"-p" => index += 1,
                _ if word.starts_with(b"-") => index += 1,
                _ => break,
            }
        }
        if tokens.count == index {
            console::write(b"compopt: missing command name\r\n");
            self.last_status = 2;
            return;
        }
        for name in tokens.words(index, tokens.count) {
            let Some(completion_index) = self.completion_index(name) else {
                self.last_status = 1;
                return;
            };
            let completion = &mut self.completions[completion_index];
            if let Some(value) = wordlist {
                completion.wordlist = value;
            }
            if let Some(value) = action {
                completion.action = value;
            }
            if let Some(value) = prefix {
                completion.prefix = value;
            }
            if let Some(value) = suffix {
                completion.suffix = value;
            }
        }
        self.last_status = 0;
    }

    fn compgen_command(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut action = 0u8;
        let mut wordlist = StoredText::EMPTY;
        let mut prefix = StoredText::EMPTY;
        let mut suffix = StoredText::EMPTY;
        let mut index = 0usize;
        while let Some(word) = tokens.word(index) {
            match word {
                b"-A" => {
                    let Some(value) = tokens.word(index + 1) else {
                        self.last_status = 2;
                        return;
                    };
                    action = value.first().copied().unwrap_or(0);
                    index += 2;
                }
                b"-W" | b"-G" => {
                    let Some(value) = tokens.word(index + 1) else {
                        self.last_status = 2;
                        return;
                    };
                    wordlist = StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY);
                    index += 2;
                }
                b"-P" => {
                    let Some(value) = tokens.word(index + 1) else {
                        self.last_status = 2;
                        return;
                    };
                    prefix = StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY);
                    index += 2;
                }
                b"-S" => {
                    let Some(value) = tokens.word(index + 1) else {
                        self.last_status = 2;
                        return;
                    };
                    suffix = StoredText::from_bytes(value).unwrap_or(StoredText::EMPTY);
                    index += 2;
                }
                b"-X" | b"-F" | b"-C" => {
                    console::write(b"compgen: filter functions are not available\r\n");
                    self.last_status = 2;
                    return;
                }
                _ if word.starts_with(b"-") => index += 1,
                _ => break,
            }
        }
        let current = tokens.word(index).unwrap_or(b"".as_slice());
        self.print_completion_candidates(
            action,
            wordlist.as_slice(),
            prefix.as_slice(),
            suffix.as_slice(),
            current,
        );
        self.last_status = 0;
    }

    fn print_completion_candidates(
        &self,
        action: u8,
        wordlist: &[u8],
        prefix: &[u8],
        suffix: &[u8],
        current: &[u8],
    ) {
        let emit = |candidate: &[u8]| {
            if candidate.starts_with(current) {
                console::write(prefix);
                console::write(candidate);
                console::write(suffix);
                console::write(b"\r\n");
            }
        };
        if !wordlist.is_empty() {
            for word in tokenize(wordlist).words(0, MAX_WORDS) {
                emit(word);
            }
        }
        if action == b'b' || action == b'c' {
            for name in BUILTIN_NAMES {
                if self.builtin_enabled(name) {
                    emit(name);
                }
            }
        }
        if action == b'a' || action == b'c' {
            for alias in &self.aliases[..self.alias_count] {
                emit(&alias.name[..alias.name_length]);
            }
        }
        if action == b'c' {
            for function in &self.functions[..self.function_count] {
                emit(&function.name[..function.name_length]);
            }
        }
        if action == b'v' {
            for variable in &self.variables[..self.variable_count] {
                emit(&variable.name[..variable.name_length]);
            }
            for array in &self.arrays[..self.array_count] {
                emit(&array.name[..array.name_length]);
            }
        }
        if action == b'd' {
            if let Some((entries, count)) = vfs::directory_entries(self.current_directory()) {
                for entry in &entries[..count] {
                    emit(&entry.name[..entry.name_length]);
                }
            }
        }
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
            .rev()
            .find(|variable| {
                variable.name_length == name.len() && variable.name[..variable.name_length] == *name
            })
    }

    fn variable_mut(&mut self, name: &[u8]) -> Option<&mut Variable> {
        self.variables[..self.variable_count]
            .iter_mut()
            .rev()
            .find(|variable| {
                variable.name_length == name.len() && variable.name[..variable.name_length] == *name
            })
    }

    fn set_variable(&mut self, name: &[u8], value: &[u8], readonly: bool) -> bool {
        if !valid_name(name) {
            return false;
        }
        let allexport = self.options.allexport;
        let Some(value) = StoredText::from_bytes(value) else {
            return false;
        };
        if let Some(variable) = self.variable_mut(name) {
            if variable.readonly {
                return false;
            }
            variable.value = value;
            variable.readonly |= readonly;
            variable.exported |= allexport;
            if name == b"OPTIND" {
                let stored = variable.value;
                self.sync_optind(stored.as_slice());
            }
            return true;
        }
        if self.variable_count == MAX_VARIABLES {
            return false;
        }
        self.variables[self.variable_count] = Variable {
            name: [0; 32],
            name_length: name.len(),
            value,
            exported: self.options.allexport,
            readonly,
            scope: 0,
        };
        self.variables[self.variable_count].name[..name.len()].copy_from_slice(name);
        self.variable_count += 1;
        if name == b"OPTIND" {
            self.sync_optind(value.as_slice());
        }
        true
    }

    fn unset_variable(&mut self, name: &[u8]) -> bool {
        let Some(index) = self.variables[..self.variable_count]
            .iter()
            .rposition(|variable| variable.name[..variable.name_length] == *name)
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
        let array_mode = tokens
            .words(0, tokens.count)
            .any(|word| word.starts_with(b"-") && word.contains(&b'a'));
        if tokens.count == 0 {
            self.print_variables();
            self.last_status = 0;
            return;
        }
        for index in 0..tokens.count {
            let word = tokens.word(index).unwrap_or(b"");
            if word.starts_with(b"-") {
                continue;
            }
            let mut expanded = [0u8; MAX_LINE_LENGTH];
            let expanded_value = word.split_once(|&byte| byte == b'=').map(|(_, value)| {
                let length = expand_token_range(
                    self,
                    &tokens,
                    index,
                    word.len() - value.len(),
                    word.len(),
                    &mut expanded,
                );
                &expanded[..length]
            });
            if let Some((target, _)) = word.split_once(|&byte| byte == b'=') {
                if let Some((name, index_text)) = target.rsplit_once(|&byte| byte == b'[') {
                    let Some(index_text) = index_text.strip_suffix(b"]") else {
                        self.last_status = 2;
                        return;
                    };
                    let Some(index) = parse_usize(index_text) else {
                        self.last_status = 2;
                        return;
                    };
                    if !self.set_array_value(name, index, expanded_value.unwrap_or(b"")) {
                        self.last_status = 2;
                        return;
                    }
                    continue;
                }
            }
            if array_mode && !word.contains(&b'=') {
                if !self.ensure_array(word) {
                    self.last_status = 2;
                    return;
                }
                continue;
            }
            let (name, value) = match word.split_once(|&byte| byte == b'=') {
                Some((name, _)) => (name, expanded_value),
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
            if !name.contains(&b'[')
                && self
                    .variable(name)
                    .is_some_and(|variable| variable.readonly)
            {
                console::write(b"unset: cannot unset a readonly variable\r\n");
                self.last_status = 1;
                return;
            }
            if name.contains(&b'[') {
                let _ = self.unset_array_element(name);
            } else {
                let _ = self.unset_array(name);
                let _ = self.unset_variable(name);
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
        for array in &self.arrays[..self.array_count] {
            console::write(b"declare -a ");
            console::write(&array.name[..array.name_length]);
            console::write(b"=(");
            let mut emitted = false;
            for (index, value) in array.values[..array.value_count]
                .iter()
                .enumerate()
                .filter(|(index, _)| array.present[*index])
            {
                if emitted {
                    console::write(b" ");
                }
                console::write(b"[");
                console::write_number(index as u64);
                console::write(b"]=\"");
                console::write(value.as_slice());
                console::write(b"\"");
                emitted = true;
            }
            console::write(b")\r\n");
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
        } else if self.function_index(name).is_some() {
            console::write(b" is a function\r\n");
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
            if self.alias(name).is_some() || self.function_index(name).is_some() || is_builtin(name)
            {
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
        if tokens.word(index).is_none() {
            console::write(b"printf: missing format\r\n");
            self.last_status = 2;
            return;
        };
        let mut expanded_format = [0u8; MAX_LINE_LENGTH];
        let format_length = expand_token(self, &tokens, index, &mut expanded_format);
        let mut valid_number = true;
        let Some((output, length)) = format_printf(
            self,
            &tokens,
            index + 1,
            &expanded_format[..format_length],
            &mut valid_number,
        ) else {
            console::write(b"printf: output too long\r\n");
            self.last_status = 2;
            return;
        };
        if !valid_number {
            console::write(b"printf: invalid numeric argument\r\n");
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

    fn source_file(&mut self, arguments: &[u8]) -> bool {
        let tokens = tokenize(arguments);
        if tokens.invalid || tokens.count == 0 {
            console::write(b"source: missing or invalid file\r\n");
            self.last_status = 2;
            return true;
        }
        if self.script_depth == 8 {
            console::write(b"source: nesting is too deep\r\n");
            self.last_status = 1;
            return true;
        }
        let mut expanded_path = [0u8; MAX_LINE_LENGTH];
        let path_length = expand_token(self, &tokens, 0, &mut expanded_path);
        let path = &expanded_path[..path_length];
        let Some((resolved, length)) = resolve_path(self, path) else {
            print_path_error(b"source", path, b"No such file or directory");
            self.last_status = 1;
            return true;
        };
        let Some(data) = vfs::lookup(&resolved[..length]) else {
            print_path_error(b"source", path, b"No such file or directory");
            self.last_status = 1;
            return true;
        };
        if is_binary(data) {
            console::write(b"source: binary file\r\n");
            self.last_status = 1;
            return true;
        }
        let mut source_arguments = TokenList::new();
        for index in 1..tokens.count {
            let mut expanded = [0u8; MAX_LINE_LENGTH];
            let expanded_length = expand_token(self, &tokens, index, &mut expanded);
            if !source_arguments.push_word(&expanded[..expanded_length], true) {
                console::write(b"source: too many arguments\r\n");
                self.last_status = 2;
                return true;
            }
        }
        if !self.push_function_frame(path, &source_arguments, 0) {
            console::write(b"source: too many arguments\r\n");
            self.last_status = 2;
            return true;
        }
        self.source_depth += 1;
        self.last_status = 0;
        self.flow = Flow::Normal;
        let keep_running = self.execute_line(data);
        let flow = self.flow;
        self.flow = if flow == Flow::Return {
            Flow::Normal
        } else {
            flow
        };
        self.source_depth -= 1;
        self.pop_function_frame();
        keep_running
    }

    fn read_variable(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        let mut index = 0usize;
        let mut array_name = None;
        let mut prompt = b"".as_slice();
        while let Some(word) = tokens.word(index) {
            if word == b"-r" {
                index += 1;
            } else if word == b"-p" {
                let Some(value) = tokens.word(index + 1) else {
                    console::write(b"read: -p requires a prompt\r\n");
                    self.last_status = 2;
                    return;
                };
                prompt = value;
                index += 2;
            } else if word == b"-a" {
                let Some(value) = tokens.word(index + 1) else {
                    console::write(b"read: -a requires an array name\r\n");
                    self.last_status = 2;
                    return;
                };
                array_name = Some(value);
                index += 2;
            } else if word == b"--" {
                index += 1;
                break;
            } else {
                break;
            }
        }
        let mut names = [b"".as_slice(); MAX_WORDS];
        let mut name_count = 0usize;
        if array_name.is_none() && tokens.word(index).is_none() {
            names[0] = b"REPLY";
            name_count = 1;
        } else {
            for name in tokens.words(index, tokens.count) {
                if name_count == MAX_WORDS {
                    self.last_status = 2;
                    return;
                }
                names[name_count] = name;
                name_count += 1;
            }
        }
        let Some((value, length)) = self.read_input_line(prompt) else {
            if self.last_status != 130 {
                self.last_status = 1;
            }
            return;
        };
        if self.store_read_fields(&value[..length], &names[..name_count], array_name) {
            self.last_status = 0;
        } else {
            self.last_status = 1;
        }
    }

    fn read_input_line(&mut self, prompt: &[u8]) -> Option<([u8; MAX_LINE_LENGTH], usize)> {
        console::write(prompt);
        let mut keyboard = keyboard::Keyboard::new();
        if self.uefi_input.is_none() {
            keyboard.init();
        }
        let mut value = [0u8; MAX_LINE_LENGTH];
        let mut length = 0usize;
        loop {
            let byte = if let Some(protocol) = self.uefi_input {
                keyboard
                    .poll_uefi(protocol.as_ptr())
                    .or_else(console::serial_read_byte)
            } else {
                keyboard.poll().or_else(console::serial_read_byte)
            };
            let Some(byte) = byte else {
                unsafe { x86_64::pause() };
                continue;
            };
            match byte {
                b'\r' | b'\n' => {
                    console::write(b"\r\n");
                    return Some((value, length));
                }
                3 => {
                    console::write(b"^C\r\n");
                    self.last_status = 130;
                    return None;
                }
                4 => return None,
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
    }

    fn store_read_fields(
        &mut self,
        input: &[u8],
        names: &[&[u8]],
        array_name: Option<&[u8]>,
    ) -> bool {
        let default_ifs = *b" \t\n";
        let mut stored_ifs = [0u8; 96];
        let ifs = if let Some(variable) = self.variable(b"IFS") {
            let length = variable.value.length;
            stored_ifs[..length].copy_from_slice(variable.value.as_slice());
            &stored_ifs[..length]
        } else {
            default_ifs.as_slice()
        };
        let mut ranges = [(0usize, 0usize); MAX_WORDS];
        let mut field_count = 0usize;
        let mut position = 0usize;
        while position < input.len() && field_count < MAX_WORDS {
            while position < input.len()
                && ifs.contains(&input[position])
                && matches!(input[position], b' ' | b'\t' | b'\n')
            {
                position += 1;
            }
            if position == input.len() {
                break;
            }
            let start = position;
            while position < input.len() && !ifs.contains(&input[position]) {
                position += 1;
            }
            ranges[field_count] = (start, position);
            field_count += 1;
            if position < input.len() {
                let delimiter = input[position];
                position += 1;
                if !matches!(delimiter, b' ' | b'\t' | b'\n')
                    && position == input.len()
                    && field_count < MAX_WORDS
                {
                    ranges[field_count] = (position, position);
                    field_count += 1;
                }
            }
        }
        if let Some(name) = array_name {
            if !self.ensure_array(name) {
                return false;
            }
            let array = self.array_mut(name).unwrap();
            array.values = [StoredText::EMPTY; MAX_ARRAY_VALUES];
            array.present = [false; MAX_ARRAY_VALUES];
            array.value_count = 0;
            for (index, (start, end)) in ranges[..field_count].iter().enumerate() {
                let Some(value) = StoredText::from_bytes(&input[*start..*end]) else {
                    return false;
                };
                array.values[index] = value;
                array.present[index] = true;
                array.value_count = index + 1;
            }
            return true;
        }
        if names.is_empty() {
            return self.set_variable(b"REPLY", input, false);
        }
        for (index, name) in names.iter().enumerate() {
            let mut joined = [0u8; MAX_LINE_LENGTH];
            let value = if index + 1 == names.len() {
                let (start, _) = ranges.get(index).copied().unwrap_or((0, 0));
                let mut end = input.len();
                while end > start
                    && ifs.contains(&input[end - 1])
                    && matches!(input[end - 1], b' ' | b'\t' | b'\n')
                {
                    end -= 1;
                }
                let length = end - start;
                joined[..length].copy_from_slice(&input[start..end]);
                &joined[..length]
            } else {
                ranges
                    .get(index)
                    .map_or(b"".as_slice(), |(start, end)| &input[*start..*end])
            };
            if !self.set_variable(name, value, false) {
                return false;
            }
        }
        true
    }

    fn assign_number(&mut self, arguments: &[u8]) {
        let tokens = tokenize(arguments);
        if tokens.count == 0 {
            console::write(b"let: missing expression\r\n");
            self.last_status = 2;
            return;
        }
        let mut result = Some(1i64);
        for expression in tokens.words(0, tokens.count) {
            result = self.evaluate_arithmetic(expression);
            if result.is_none() {
                break;
            }
        }
        match result {
            Some(value) => self.last_status = i64::from(value == 0),
            None => {
                console::write(b"let: invalid arithmetic expression\r\n");
                self.last_status = 1;
            }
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
  help [-dms] [pattern ...] Show command help and variable topics\r\n\
  echo / printf / : / true / false\r\n\
  test / [ ... ] / [[ ... ]] Evaluate expressions\r\n\
  pwd / cd / pushd / popd / dirs\r\n\
  ls / cat / head / tail / wc / grep Read the read-only VFS\r\n\
  uname / date / whoami / free / clear\r\n\
  export / readonly / declare / typeset / unset / set\r\n\
  env / printenv / alias / unalias / history / fc\r\n\
  enable / builtin / type / command / eval / source / .\r\n\
  read / let / ((expr)) / printf -v / local / shift\r\n\
  if / while / until / for / select / case / { ... }\r\n\
  function / break / continue / return / getopts / caller\r\n\
  mapfile / readarray / trap / shopt\r\n\
  complete / compgen / compopt / bind\r\n\
  umask / ulimit / times / time / hash\r\n\
  install / update / upgrade / wifi / dhcp / ssh / run-init / safe_mode / exit / logout\r\n\
  jobs / fg / bg / wait / disown / suspend / coproc / kill / exec\r\n\
  mkdir / rmdir / rm / touch / cp / mv / ln / chmod / chown / dd / tee\r\n\
  hostname / id / groups / which / seq / basename / dirname\r\n\
  sort / uniq / cut / find / sleep / nano\r\n\
\r\n\
Single-process limits: no jobs, external processes, pipelines, redirections, or writable files.\r\n",
    );
}

fn print_help_command(arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let mut mode = 0u8;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word == b"--" {
            index += 1;
            break;
        }
        if word.len() < 2 || word[0] != b'-' {
            break;
        }
        for option in &word[1..] {
            match option {
                b'd' => mode |= 1,
                b'm' => mode |= 2,
                b's' => mode |= 4,
                _ => {
                    console::write(b"help: invalid option\r\n");
                    return false;
                }
            }
        }
        index += 1;
    }
    if index == tokens.count {
        if mode == 0 {
            print_help();
            return true;
        }
        for name in BUILTIN_NAMES.iter().chain(HELP_EXTRA_NAMES.iter()) {
            emit_help_topic(name, mode);
        }
        return true;
    }
    let mut matched_any = false;
    for pattern in tokens.words(index, tokens.count) {
        let mut matched = false;
        for name in BUILTIN_NAMES.iter().chain(HELP_EXTRA_NAMES.iter()) {
            if wildcard_match(pattern, name) && help_topic(name).is_some() {
                emit_help_topic(name, mode);
                matched = true;
                matched_any = true;
            }
        }
        if !matched {
            console::write(b"help: no help topics match `");
            console::write(pattern);
            console::write(b"'\r\n");
            return false;
        }
    }
    matched_any
}

fn emit_help_topic(name: &[u8], mode: u8) {
    let Some(topic) = help_topic(name) else {
        return;
    };
    if mode & 1 != 0 {
        console::write(name);
        console::write(b"\t");
    }
    if mode & 2 != 0 {
        console::write(b"LibraryOS help: ");
        console::write(name);
        console::write(b"\r\n");
    }
    console::write(topic);
}

fn help_topic(name: &[u8]) -> Option<&'static [u8]> {
    Some(match name {
        b"help" => b"help [-dms] [pattern ...]: show help; -d descriptions, -m manual format, -s usage\r\n".as_slice(),
        b"echo" => b"echo [-ne] [text]: print text with optional newline and escapes\r\n".as_slice(),
        b"printf" => b"printf [-v NAME] FORMAT [ARG ...]: format text\r\n".as_slice(),
        b":" | b"true" => b": / true: return success\r\n".as_slice(),
        b"false" => b"false: return failure\r\n".as_slice(),
        b"test" | b"[" => b"test EXPR or [ EXPR ]: compare strings, integers, files and directories\r\n".as_slice(),
        b"[[" => b"[[ EXPR ]]: evaluate conditional expressions with && and ||\r\n".as_slice(),
        b"]]" => b"Shell grammar keyword: close a [[ ... ]] conditional expression.\r\n".as_slice(),
        b"pwd" => b"pwd: print the current VFS directory\r\n".as_slice(),
        b"cd" => b"cd [-L|-P] [PATH]: change directory; use - to return to OLDPWD\r\n".as_slice(),
        b"pushd" => b"pushd [PATH]: push the current directory and change directory\r\n".as_slice(),
        b"popd" => b"popd: restore the most recently pushed directory\r\n".as_slice(),
        b"dirs" => b"dirs: print the directory stack\r\n".as_slice(),
        b"ls" => b"ls [PATH]: list the read-only VFS\r\n".as_slice(),
        b"cat" | b"head" | b"tail" | b"wc" | b"grep" => {
            b"Read a VFS text file; grep supports fixed strings with -i, -n and -v\r\n".as_slice()
        }
        b"uname" => b"uname [-a|-s|-r|-m]: print system information\r\n".as_slice(),
        b"date" => b"date: print the CMOS RTC date as YYYY-MM-DD HH:MM:SS\r\n".as_slice(),
        b"whoami" => b"whoami: print root\r\n".as_slice(),
        b"free" => b"free [-b|-k|-m]: print physical memory usage\r\n".as_slice(),
        b"clear" => b"clear: clear the console\r\n".as_slice(),
        b"export" => b"export [-fn] [NAME=VALUE ...]: export variables to the shell environment\r\n".as_slice(),
        b"readonly" => b"readonly [-aAf] [NAME=VALUE ...]: make variables readonly\r\n".as_slice(),
        b"declare" | b"typeset" => b"declare [-aAfgiFIlrntux] [NAME=VALUE ...]: declare variables and arrays\r\n".as_slice(),
        b"unset" => b"unset [-f] [-v] [NAME ...]: remove variables, arrays or functions\r\n".as_slice(),
        b"set" => b"set [--abefhkmnptuvxBCHP] [-o OPTION] [ARG ...]: set shell options or positionals\r\n".as_slice(),
        b"env" => b"env: print exported variables; process execution is unavailable\r\n".as_slice(),
        b"printenv" => b"printenv [NAME ...]: print exported variables\r\n".as_slice(),
        b"alias" => b"alias [-p] [NAME=VALUE ...]: list or define aliases\r\n".as_slice(),
        b"unalias" => b"unalias [-a] [NAME ...]: remove aliases\r\n".as_slice(),
        b"history" => b"history [-c] [-d OFFSET] [N]: list or clear command history\r\n".as_slice(),
        b"fc" => b"fc [-e NAME] [-lnr] [FIRST] [LAST] or fc -s [PAT=REP] [COMMAND]\r\n".as_slice(),
        b"enable" => b"enable [-a] [-dnps] [-f FILENAME] [NAME ...]: list or enable builtins\r\n".as_slice(),
        b"builtin" => b"builtin SHELL-BUILTIN [ARG ...]: run a shell builtin\r\n".as_slice(),
        b"type" => b"type [-afptP] NAME ...: describe commands and builtins\r\n".as_slice(),
        b"command" => b"command [-pvV] COMMAND [ARG ...]: run or describe a builtin\r\n".as_slice(),
        b"eval" => b"eval [ARG ...]: concatenate arguments and execute shell code\r\n".as_slice(),
        b"." | b"source" => b"source FILE [ARG ...]: execute a VFS script with positional parameters\r\n".as_slice(),
        b"read" => b"read [-ers] [-a ARRAY] [-d DELIM] [-i TEXT] [-n N] [-N N] [-p PROMPT] [-t FD] [-u FD] [NAME ...]\r\n".as_slice(),
        b"let" => b"let EXPR ...: evaluate arithmetic expressions\r\n".as_slice(),
        b"umask" => b"umask [-p] [-S] [MODE]: print or set the shell file-creation mask\r\n".as_slice(),
        b"ulimit" => b"ulimit [-a] [-c|-d|-n|-s|-t|-u|-v]: query fixed kernel limits\r\n".as_slice(),
        b"times" => b"times: print shell and child CPU times; measurements are unavailable\r\n".as_slice(),
        b"time" => b"time [-p] COMMAND [ARG ...]: run a builtin; timing is unavailable\r\n".as_slice(),
        b"hash" => b"hash [-lr] [-p PATH] [-dt] [NAME]: external command lookup is unavailable\r\n".as_slice(),
        b"install" => b"install: open the LibraryOS volume/disk installation interface\r\n".as_slice(),
        b"update" => b"update [PACKAGE]: check current and available versions without writing\r\n".as_slice(),
        b"upgrade" => b"upgrade [PACKAGE]: install a newer verified package to a separate EFI partition\r\n".as_slice(),
        b"wifi" => b"wifi [status|scan|connect SSID|disconnect]: manage firmware WiFi2 in live mode\r\n".as_slice(),
        b"dhcp" => b"dhcp: acquire an IPv4 lease with UEFI DHCP4 in live mode\r\n".as_slice(),
        b"ssh" => b"ssh [user@]host[:port]: connect with SSH-2.0 in live mode\r\n".as_slice(),
        b"run-init" => b"run-init: leave live mode and execute /init in kernel mode\r\n".as_slice(),
        b"safe_mode" => {
            b"safe_mode: reboot into low-memory ASCII Safe Mode (shell only, no kernel)\r\n".as_slice()
        }
        b"jobs" | b"fg" | b"bg" | b"wait" | b"disown" | b"suspend" | b"coproc" => {
            b"No jobs are available in the single-process kernel.\r\n".as_slice()
        }
        b"kill" => b"kill [-s SIGSPEC | -n SIGNUM | -SIGSPEC] PID | JOBSPEC ... or kill -l [SIGSPEC]\r\n".as_slice(),
        b"exit" | b"logout" => b"exit [STATUS] / logout: halt the shell\r\n".as_slice(),
        b"exec" => b"exec [-cl] [-a NAME] [COMMAND [ARG ...]]: process replacement is unavailable\r\n".as_slice(),
        b"if" => b"if COMMANDS; then COMMANDS; [elif COMMANDS; then COMMANDS;] ... [else COMMANDS;] fi\r\n".as_slice(),
        b"while" | b"until" => b"while/until COMMANDS; do COMMANDS; done\r\n".as_slice(),
        b"for" => b"for NAME [in WORDS ...]; do COMMANDS; done; or for ((EXPR; EXPR; EXPR)); do ...; done\r\n".as_slice(),
        b"select" => b"select NAME [in WORDS ...]; do COMMANDS; done\r\n".as_slice(),
        b"case" => b"case WORD in PATTERN) COMMANDS ;; esac\r\n".as_slice(),
        b"function" => b"function NAME { COMMANDS; } or NAME() { COMMANDS; }\r\n".as_slice(),
        b"{" => b"{ COMMANDS; }: group commands in the current shell\r\n".as_slice(),
        b"!" => b"! COMMAND: negate a command's status\r\n".as_slice(),
        b"((" => b"(( EXPR )): evaluate an arithmetic expression; success means nonzero\r\n".as_slice(),
        b"break" | b"continue" => b"break/continue [N]: leave or continue N enclosing loops\r\n".as_slice(),
        b"return" => b"return [N]: return from a function or sourced script\r\n".as_slice(),
        b"shift" => b"shift [N]: shift positional parameters\r\n".as_slice(),
        b"getopts" => b"getopts OPTSTRING NAME [ARG ...]: parse short options\r\n".as_slice(),
        b"mapfile" | b"readarray" => b"mapfile [-d DELIM] [-n COUNT] [-O ORIGIN] [-s COUNT] [-t] ARRAY\r\n".as_slice(),
        b"local" => b"local [OPTION] [NAME=VALUE ...]: create function-local variables\r\n".as_slice(),
        b"caller" => b"caller [EXPR]: print the active function call frame\r\n".as_slice(),
        b"trap" => b"trap [-lp] [ACTION SIGNAL ...]: record trap actions; execution is unavailable\r\n".as_slice(),
        b"shopt" => b"shopt [-pqsu] [-o] [OPTNAME ...]: query or change shell options\r\n".as_slice(),
        b"complete" => b"complete [-abcdefgjksuv] [ACTION ...] [NAME ...]: register completion specs\r\n".as_slice(),
        b"compgen" => b"compgen [-abcdefgjksuv] [-A ACTION] [-G GLOBPAT] [-W WORDLIST] [-P PREFIX] [-S SUFFIX] [-I] [-F] [-C] [-X] [WORD]\r\n".as_slice(),
        b"compopt" => b"compopt [-o|+o OPTION] [-DEI] [NAME ...]: modify completion specs\r\n".as_slice(),
        b"bind" => b"bind [-lpsvPSVX] [-m KEYMAP] [-q KEYSEQ]: no readline keymap engine is available\r\n".as_slice(),
        b"mkdir" | b"rmdir" | b"rm" | b"touch" | b"cp" | b"mv" | b"ln" | b"chmod"
        | b"chown" | b"dd" | b"tee" => {
            b"This command requires a writable filesystem; the boot VFS is read-only.\r\n".as_slice()
        }
        b"hostname" => b"hostname: print the system hostname\r\n".as_slice(),
        b"id" => b"id: print the fixed root identity (uid=0 gid=0)\r\n".as_slice(),
        b"groups" => b"groups [USER ...]: print group membership; only root exists\r\n".as_slice(),
        b"which" => b"which [-a] NAME ...: locate a builtin or VFS command path\r\n".as_slice(),
        b"seq" => b"seq [FIRST [INCREMENT]] LAST: print a number sequence\r\n".as_slice(),
        b"basename" => b"basename PATH [SUFFIX]: strip directory and optional suffix\r\n".as_slice(),
        b"dirname" => b"dirname PATH ...: print the parent directory\r\n".as_slice(),
        b"sort" => b"sort [-r] [-u] [-n] FILE: sort the lines of a VFS text file\r\n".as_slice(),
        b"uniq" => b"uniq [-c|-d|-u] FILE: filter repeated adjacent lines\r\n".as_slice(),
        b"cut" => b"cut -d DELIM -f LIST FILE: print selected delimiter-separated fields\r\n".as_slice(),
        b"find" => b"find PATH [-name PATTERN] [-type f|d]: walk the read-only VFS\r\n".as_slice(),
        b"sleep" => b"sleep SECONDS [SECONDS ...]: pause using the firmware timer\r\n".as_slice(),
        b"nano" => b"nano [FILE]: edit a VFS text file in a full-screen editor (buffer is not saved)\r\n".as_slice(),
        b"then" | b"else" | b"elif" | b"fi" | b"do" | b"done" | b"esac" | b"}" => {
            b"Shell grammar keyword: use it inside its matching compound command.\r\n".as_slice()
        }
        b"variables" => b"Shell variables: PWD, OLDPWD, HOME, IFS, OPTIND, OPTARG, UID, EUID, PPID, RANDOM, SECONDS and user variables\r\n".as_slice(),
        _ => return None,
    })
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
    for index in start..tokens.count {
        if index != start && !append_byte(&mut text, &mut text_length, b' ') {
            break;
        }
        let mut expanded = [0u8; MAX_LINE_LENGTH];
        let length = expand_token(shell, &tokens, index, &mut expanded);
        if !append_bytes(&mut text, &mut text_length, &expanded[..length]) {
            break;
        }
    }
    if escapes {
        write_escaped(&text[..text_length]);
    } else {
        console::write(&text[..text_length]);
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
    let mut digits = [0u8; 20];
    let mut length = 0usize;
    let mut rest = value;
    loop {
        digits[length] = b'0' + (rest % 10) as u8;
        length += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for _ in length..width {
        console::write(b" ");
    }
    while length > 0 {
        length -= 1;
        console::write(&digits[length..length + 1]);
    }
}

fn print_listing(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let mut long = false;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word.len() < 2 || word[0] != b'-' {
            break;
        }
        let mut valid = true;
        for option in &word[1..] {
            match option {
                b'a' | b'A' | b'1' | b'F' => {}
                b'l' => long = true,
                _ => valid = false,
            }
        }
        if !valid {
            console::write(b"ls: invalid option\r\n");
            return false;
        }
        index += 1;
    }
    let path = tokens.word(index).unwrap_or(shell.current_directory());
    let Some((resolved, length)) = resolve_path(shell, path) else {
        print_path_error(b"ls", path, b"No such file or directory");
        return false;
    };
    let path = &resolved[..length];
    if let Some(data) = vfs::lookup(path) {
        if long {
            write_long_entry(path, data.len(), false);
        } else {
            console::write(path);
            console::write(b"\r\n");
        }
        return true;
    }
    let Some((entries, count)) = vfs::directory_entries(path) else {
        print_path_error(b"ls", path, b"No such file or directory");
        return false;
    };
    for entry in &entries[..count] {
        let name = &entry.name[..entry.name_length];
        if long {
            let mut child = [0u8; 128];
            let mut child_length = 0usize;
            if path.len() + 1 + name.len() <= child.len() {
                child[..path.len()].copy_from_slice(path);
                child[path.len()] = b'/';
                child[path.len() + 1..path.len() + 1 + name.len()].copy_from_slice(name);
                child_length = path.len() + 1 + name.len();
            }
            let child = &child[..child_length];
            let size = vfs::lookup(child).map_or(0, |data| data.len());
            write_long_entry(name, size, entry.directory);
        } else {
            console::write(name);
            if entry.directory {
                console::write(b"/");
            }
            console::write(b"\r\n");
        }
    }
    true
}

fn write_long_entry(name: &[u8], size: usize, directory: bool) {
    if directory {
        console::write(b"drwxr-xr-x root root   - ");
    } else {
        console::write(b"-rw-r--r-- root root ");
        console::write_number(size as u64);
        console::write(b" ");
    }
    console::write(name);
    console::write(b"\r\n");
}

fn print_cat(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count == 0 {
        console::write(b"cat: missing file operand\r\n");
        return false;
    }
    let mut number = false;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word == b"--" {
            index += 1;
            break;
        }
        if word.len() >= 2 && word[0] == b'-' {
            let mut valid = true;
            for option in &word[1..] {
                if *option != b'n' {
                    valid = false;
                }
            }
            if !valid {
                console::write(b"cat: invalid option\r\n");
                return false;
            }
            number = true;
            index += 1;
        } else {
            break;
        }
    }
    if index == tokens.count {
        console::write(b"cat: missing file operand\r\n");
        return false;
    }
    for path in tokens.words(index, tokens.count) {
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
        if number {
            print_numbered_lines(data);
        } else {
            print_lines(data);
        }
    }
    true
}

fn print_head(shell: &Shell, arguments: &[u8]) -> bool {
    print_head_or_tail(shell, arguments, true)
}

fn print_tail(shell: &Shell, arguments: &[u8]) -> bool {
    print_head_or_tail(shell, arguments, false)
}

const MAX_SLEEP_MICROSECONDS: u64 = 86_400 * 1_000_000;

fn sleep_command(arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count == 0 {
        console::write(b"sleep: missing operand\r\n");
        return false;
    }
    let mut total_microseconds = 0u64;
    for index in 0..tokens.count {
        let Some(microseconds) = parse_seconds(tokens.word(index).unwrap_or(b"")) else {
            console::write(b"sleep: invalid time interval\r\n");
            return false;
        };
        total_microseconds = total_microseconds.saturating_add(microseconds);
    }
    let total_microseconds = total_microseconds.min(MAX_SLEEP_MICROSECONDS);
    if total_microseconds != 0 && !uefi::stall(total_microseconds) {
        console::write(b"sleep: timing is not available\r\n");
        return false;
    }
    true
}

fn parse_seconds(value: &[u8]) -> Option<u64> {
    let (whole, fraction) = match value.split_once(|&byte| byte == b'.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (value, b"".as_slice()),
    };
    let seconds = if whole.is_empty() {
        0u64
    } else {
        parse_usize(whole)? as u64
    };
    let mut microseconds = seconds.saturating_mul(1_000_000);
    if !fraction.is_empty() {
        if fraction.len() > 6 || fraction.iter().any(|byte| !byte.is_ascii_digit()) {
            return None;
        }
        let mut multiplier = 1_000_000u64;
        for byte in fraction {
            multiplier /= 10;
            microseconds += u64::from(byte - b'0') * multiplier;
        }
    }
    Some(microseconds)
}

fn print_seq(arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count == 0 || tokens.count > 3 {
        console::write(b"seq: usage: seq [FIRST [INCREMENT]] LAST\r\n");
        return false;
    }
    let parsed = [
        tokens.word(0).and_then(parse_i64),
        tokens.word(1).and_then(parse_i64),
        tokens.word(2).and_then(parse_i64),
    ];
    let (first, increment, last) = match tokens.count {
        1 => (Some(1i64), Some(1i64), parsed[0]),
        2 => (parsed[0], Some(1i64), parsed[1]),
        _ => (parsed[0], parsed[1], parsed[2]),
    };
    let (Some(first), Some(increment), Some(last)) = (first, increment, last) else {
        console::write(b"seq: invalid number\r\n");
        return false;
    };
    if increment == 0 {
        console::write(b"seq: increment must not be zero\r\n");
        return false;
    }
    let mut value = first;
    loop {
        if (increment > 0 && value > last) || (increment < 0 && value < last) {
            break;
        }
        write_signed_number_line(value);
        match value.checked_add(increment) {
            Some(next) => value = next,
            None => break,
        }
    }
    true
}

fn write_signed_number_line(value: i64) {
    if value < 0 {
        console::write(b"-");
    }
    console::write_number(value.unsigned_abs());
    console::write(b"\r\n");
}

fn print_basename(arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count == 0 {
        console::write(b"basename: missing operand\r\n");
        return false;
    }
    if tokens.count > 2 {
        console::write(b"basename: extra operand\r\n");
        return false;
    }
    let path = tokens.word(0).unwrap_or(b"");
    let mut name = basename_component(path);
    if let Some(suffix) = tokens.word(1) {
        name = strip_name_suffix(name, suffix);
    }
    console::write(name);
    console::write(b"\r\n");
    true
}

fn basename_component(path: &[u8]) -> &[u8] {
    let trimmed = trim_trailing_slashes(path);
    if trimmed.is_empty() || trimmed == b"/" {
        return b"/";
    }
    match trimmed.iter().rposition(|&byte| byte == b'/') {
        Some(index) => &trimmed[index + 1..],
        None => trimmed,
    }
}

fn strip_name_suffix<'a>(name: &'a [u8], suffix: &[u8]) -> &'a [u8] {
    if suffix.is_empty() || name.len() <= suffix.len() || !name.ends_with(suffix) {
        return name;
    }
    &name[..name.len() - suffix.len()]
}

fn trim_trailing_slashes(path: &[u8]) -> &[u8] {
    let mut end = path.len();
    while end > 1 && path[end - 1] == b'/' {
        end -= 1;
    }
    if path == b"/" {
        return path;
    }
    &path[..end]
}

fn print_dirname(arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count == 0 {
        console::write(b"dirname: missing operand\r\n");
        return false;
    }
    if tokens.count > 1 {
        console::write(b"dirname: extra operand\r\n");
        return false;
    }
    let trimmed = trim_trailing_slashes(tokens.word(0).unwrap_or(b""));
    let directory = match trimmed.iter().rposition(|&byte| byte == b'/') {
        None => b".".as_slice(),
        Some(0) => b"/".as_slice(),
        Some(index) => {
            let mut end = index;
            while end > 0 && trimmed[end - 1] == b'/' {
                end -= 1;
            }
            if end == 0 {
                b"/".as_slice()
            } else {
                &trimmed[..end]
            }
        }
    };
    console::write(directory);
    console::write(b"\r\n");
    true
}

const WHICH_DIRECTORIES: [&[u8]; 3] = [b"/bin", b"/usr/bin", b"/sbin"];

fn print_which(_shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    if tokens.count == 0 {
        console::write(b"which: missing operand\r\n");
        return false;
    }
    let mut all = false;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word == b"--" {
            index += 1;
            break;
        }
        if word.len() >= 2 && word[0] == b'-' {
            let mut valid = true;
            for option in &word[1..] {
                if *option != b'a' {
                    valid = false;
                }
            }
            if !valid {
                console::write(b"which: invalid option\r\n");
                return false;
            }
            all = true;
            index += 1;
        } else {
            break;
        }
    }
    let mut found = true;
    for name in tokens.words(index, tokens.count) {
        let mut located = false;
        if is_builtin(name) {
            console::write(name);
            console::write(b": shell builtin\r\n");
            located = true;
        } else {
            for directory in WHICH_DIRECTORIES {
                let mut candidate = [0u8; 64];
                if directory.len() + 1 + name.len() > candidate.len() {
                    continue;
                }
                candidate[..directory.len()].copy_from_slice(directory);
                candidate[directory.len()] = b'/';
                candidate[directory.len() + 1..directory.len() + 1 + name.len()]
                    .copy_from_slice(name);
                let candidate = &candidate[..directory.len() + 1 + name.len()];
                if vfs::lookup(candidate).is_some() && !vfs::is_directory(candidate) {
                    console::write(candidate);
                    console::write(b"\r\n");
                    located = true;
                    if !all {
                        break;
                    }
                }
            }
        }
        if !located {
            found = false;
        }
    }
    found
}

const FIND_DEPTH_LIMIT: usize = 6;
const FIND_RESULT_LIMIT: usize = 256;

fn print_find(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let mut index = 0usize;
    let mut start_word: Option<&[u8]> = None;
    if let Some(word) = tokens.word(0) {
        if !word.starts_with(b"-") {
            start_word = Some(word);
            index = 1;
        }
    }
    let mut pattern: Option<&[u8]> = None;
    let mut file_type: Option<u8> = None;
    while let Some(word) = tokens.word(index) {
        match word {
            b"-name" => {
                let Some(next) = tokens.word(index + 1) else {
                    console::write(b"find: missing pattern after -name\r\n");
                    return false;
                };
                pattern = Some(next);
                index += 2;
            }
            b"-type" => {
                let Some(next) = tokens.word(index + 1) else {
                    console::write(b"find: missing type after -type\r\n");
                    return false;
                };
                match next {
                    b"f" | b"d" => file_type = Some(next[0]),
                    _ => {
                        console::write(b"find: invalid -type argument\r\n");
                        return false;
                    }
                }
                index += 2;
            }
            _ => {
                console::write(b"find: unsupported option\r\n");
                return false;
            }
        }
    }
    let start = match start_word {
        Some(word) => word,
        None => shell.current_directory(),
    };
    let Some((resolved, length)) = resolve_path(shell, start) else {
        print_path_error(b"find", start, b"No such file or directory");
        return false;
    };
    let resolved = &resolved[..length];
    if !vfs::is_directory(resolved) && vfs::lookup(resolved).is_none() {
        print_path_error(b"find", resolved, b"No such file or directory");
        return false;
    }
    let mut count = 0usize;
    find_walk(resolved, pattern, file_type, &mut count, 0);
    true
}

fn find_walk(
    path: &[u8],
    pattern: Option<&[u8]>,
    file_type: Option<u8>,
    count: &mut usize,
    depth: usize,
) {
    if *count >= FIND_RESULT_LIMIT || depth > FIND_DEPTH_LIMIT {
        return;
    }
    let is_directory = vfs::is_directory(path);
    if matches_type(is_directory, file_type) {
        let name = basename_component(path);
        let matches = pattern.is_none_or(|pattern| wildcard_match(pattern, name));
        if matches {
            console::write(path);
            console::write(b"\r\n");
            *count += 1;
        }
    }
    if !is_directory {
        return;
    }
    let Some((entries, entry_count)) = vfs::directory_entries(path) else {
        return;
    };
    for entry in &entries[..entry_count] {
        let name = &entry.name[..entry.name_length];
        let mut child = [0u8; 128];
        if path.len() + 1 + name.len() > child.len() {
            continue;
        }
        child[..path.len()].copy_from_slice(path);
        if path != b"/" {
            child[path.len()] = b'/';
        }
        let mut child_length = path.len() + usize::from(path != b"/");
        child[child_length..child_length + name.len()].copy_from_slice(name);
        child_length += name.len();
        find_walk(&child[..child_length], pattern, file_type, count, depth + 1);
    }
}

fn matches_type(is_directory: bool, file_type: Option<u8>) -> bool {
    match file_type {
        Some(b'f') => !is_directory,
        Some(b'd') => is_directory,
        _ => true,
    }
}

const TEXT_LINE_LIMIT: usize = 512;
const TEXT_LINE_LENGTH: usize = 128;

struct TextLines {
    lines: [[u8; TEXT_LINE_LENGTH]; TEXT_LINE_LIMIT],
    lengths: [usize; TEXT_LINE_LIMIT],
    count: usize,
    truncated: bool,
}

impl TextLines {
    fn new() -> Self {
        Self {
            lines: [[0; TEXT_LINE_LENGTH]; TEXT_LINE_LIMIT],
            lengths: [0; TEXT_LINE_LIMIT],
            count: 0,
            truncated: false,
        }
    }

    fn push(&mut self, line: &[u8]) {
        if self.count == TEXT_LINE_LIMIT {
            self.truncated = true;
            return;
        }
        let length = line.len().min(TEXT_LINE_LENGTH);
        self.lines[self.count][..length].copy_from_slice(&line[..length]);
        self.lengths[self.count] = length;
        self.count += 1;
    }

    fn line(&self, index: usize) -> &[u8] {
        &self.lines[index][..self.lengths[index]]
    }
}

fn load_text_lines(shell: &Shell, command: &[u8], path: &[u8]) -> Option<TextLines> {
    let Some((resolved, length)) = resolve_path(shell, path) else {
        print_path_error(command, path, b"No such file or directory");
        return None;
    };
    let resolved = &resolved[..length];
    if vfs::is_directory(resolved) {
        print_path_error(command, resolved, b"Is a directory");
        return None;
    }
    let Some(data) = vfs::lookup(resolved) else {
        print_path_error(command, resolved, b"No such file or directory");
        return None;
    };
    if is_binary(data) {
        print_path_error(command, resolved, b"binary file");
        return None;
    }
    let mut lines = TextLines::new();
    let text = data.strip_suffix(b"\n").unwrap_or(data);
    for line in text.split(|&byte| byte == b'\n') {
        lines.push(line.strip_suffix(b"\r").unwrap_or(line));
    }
    if lines.truncated {
        console::write(command);
        console::write(b": too many lines; only the first 512 are considered\r\n");
    }
    Some(lines)
}

fn print_sort(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let mut reverse = false;
    let mut unique = false;
    let mut numeric = false;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word.len() < 2 || word[0] != b'-' {
            break;
        }
        let mut valid = true;
        for option in &word[1..] {
            match option {
                b'r' => reverse = true,
                b'u' => unique = true,
                b'n' => numeric = true,
                _ => valid = false,
            }
        }
        if !valid {
            console::write(b"sort: invalid option\r\n");
            return false;
        }
        index += 1;
    }
    let Some(path) = tokens.word(index) else {
        console::write(b"sort: missing file\r\n");
        return false;
    };
    if tokens.word(index + 1).is_some() {
        console::write(b"sort: only one input file is supported\r\n");
        return false;
    }
    let Some(lines) = load_text_lines(shell, b"sort", path) else {
        return false;
    };
    let mut order = [0usize; TEXT_LINE_LIMIT];
    for (position, item) in order.iter_mut().enumerate().take(lines.count) {
        *item = position;
    }
    for slot in 1..lines.count {
        let current = order[slot];
        let mut position = slot;
        while position > 0 {
            let previous = order[position - 1];
            let mut ordering = if numeric {
                compare_numeric(lines.line(current), lines.line(previous))
            } else {
                lines.line(current).cmp(lines.line(previous))
            };
            if reverse {
                ordering = ordering.reverse();
            }
            if ordering == core::cmp::Ordering::Less {
                order[position] = previous;
                position -= 1;
            } else {
                break;
            }
        }
        order[position] = current;
    }
    let mut previous_line: Option<&[u8]> = None;
    for &item in order[..lines.count].iter() {
        let line = lines.line(item);
        if unique && previous_line == Some(line) {
            continue;
        }
        console::write(line);
        console::write(b"\r\n");
        previous_line = Some(line);
    }
    true
}

fn compare_numeric(left: &[u8], right: &[u8]) -> core::cmp::Ordering {
    let left_value = parse_numeric_prefix(left);
    let right_value = parse_numeric_prefix(right);
    left_value.cmp(&right_value).then(left.cmp(right))
}

fn parse_numeric_prefix(value: &[u8]) -> i64 {
    let value = if let Some(rest) = value.strip_prefix(b"-") {
        rest
    } else {
        value
    };
    let digits_end = value
        .iter()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(value.len());
    let digits = &value[..digits_end];
    let magnitude = if digits.is_empty() {
        0i64
    } else {
        parse_i64(digits).unwrap_or(i64::MAX)
    };
    if value.len() < digits.len() {
        -magnitude
    } else {
        magnitude
    }
}

fn print_uniq(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let mut show_counts = false;
    let mut repeated_only = false;
    let mut unique_only = false;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word.len() < 2 || word[0] != b'-' {
            break;
        }
        let mut valid = true;
        for option in &word[1..] {
            match option {
                b'c' => show_counts = true,
                b'd' => repeated_only = true,
                b'u' => unique_only = true,
                _ => valid = false,
            }
        }
        if !valid {
            console::write(b"uniq: invalid option\r\n");
            return false;
        }
        index += 1;
    }
    let Some(path) = tokens.word(index) else {
        console::write(b"uniq: missing file\r\n");
        return false;
    };
    let Some(lines) = load_text_lines(shell, b"uniq", path) else {
        return false;
    };
    let mut position = 0usize;
    while position < lines.count {
        let line = lines.line(position);
        let mut run_length = 1usize;
        while position + run_length < lines.count && lines.line(position + run_length) == line {
            run_length += 1;
        }
        let repeated = run_length > 1;
        if (repeated_only && repeated)
            || (unique_only && !repeated)
            || (!repeated_only && !unique_only)
        {
            if show_counts {
                console::write_number(run_length as u64);
                console::write(b" ");
            }
            console::write(line);
            console::write(b"\r\n");
        }
        position += run_length;
    }
    true
}

const CUT_FIELD_LIMIT: usize = 64;

fn print_cut(shell: &Shell, arguments: &[u8]) -> bool {
    let tokens = tokenize(arguments);
    let mut delimiter: Option<&[u8]> = None;
    let mut fields: Option<&[u8]> = None;
    let mut index = 0usize;
    while let Some(word) = tokens.word(index) {
        if word == b"-d" {
            let Some(next) = tokens.word(index + 1) else {
                console::write(b"cut: missing delimiter after -d\r\n");
                return false;
            };
            delimiter = Some(next);
            index += 2;
        } else if word == b"-f" {
            let Some(next) = tokens.word(index + 1) else {
                console::write(b"cut: missing field list after -f\r\n");
                return false;
            };
            fields = Some(next);
            index += 2;
        } else if let Some(value) = word.strip_prefix(b"-d") {
            if value.is_empty() {
                console::write(b"cut: missing delimiter after -d\r\n");
                return false;
            }
            delimiter = Some(value);
            index += 1;
        } else if let Some(value) = word.strip_prefix(b"-f") {
            if value.is_empty() {
                console::write(b"cut: missing field list after -f\r\n");
                return false;
            }
            fields = Some(value);
            index += 1;
        } else if word.starts_with(b"-") && word.len() > 1 {
            console::write(b"cut: invalid option\r\n");
            return false;
        } else {
            break;
        }
    }
    let Some(delimiter) = delimiter.filter(|value| value.len() == 1) else {
        console::write(b"cut: exactly one delimiter character is required\r\n");
        return false;
    };
    let Some(fields) = fields else {
        console::write(b"cut: you must specify a list of fields\r\n");
        return false;
    };
    let Some(path) = tokens.word(index) else {
        console::write(b"cut: missing file\r\n");
        return false;
    };
    let Some(selected) = parse_field_list(fields) else {
        console::write(b"cut: invalid field list\r\n");
        return false;
    };
    let Some(lines) = load_text_lines(shell, b"cut", path) else {
        return false;
    };
    for position in 0..lines.count {
        let line = lines.line(position);
        if !line.contains(&delimiter[0]) {
            console::write(line);
            console::write(b"\r\n");
            continue;
        }
        let mut printed = 0usize;
        let mut field = 0usize;
        let mut start = 0usize;
        loop {
            let end = line[start..]
                .iter()
                .position(|&byte| byte == delimiter[0])
                .map_or(line.len(), |offset| start + offset);
            field += 1;
            if field <= CUT_FIELD_LIMIT && selected[field - 1] {
                if printed != 0 {
                    console::write(delimiter);
                }
                console::write(&line[start..end]);
                printed += 1;
            }
            if end == line.len() {
                break;
            }
            start = end + 1;
        }
        console::write(b"\r\n");
    }
    true
}

fn parse_field_list(specification: &[u8]) -> Option<[bool; CUT_FIELD_LIMIT]> {
    let mut selected = [false; CUT_FIELD_LIMIT];
    let mut any = false;
    for part in specification.split(|&byte| byte == b',') {
        if part.is_empty() {
            return None;
        }
        let (start, end) = match part.split_once(|&byte| byte == b'-') {
            Some((start, end)) => (
                parse_usize(start)?,
                if end.is_empty() {
                    CUT_FIELD_LIMIT
                } else {
                    parse_usize(end)?
                },
            ),
            None => {
                let value = parse_usize(part)?;
                (value, value)
            }
        };
        if start == 0 || start > CUT_FIELD_LIMIT || end < start {
            return None;
        }
        for field in start..=end.min(CUT_FIELD_LIMIT) {
            selected[field - 1] = true;
            any = true;
        }
    }
    any.then_some(selected)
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
    while let Some(word) = tokens.word(index) {
        if word == b"-n" {
            let Some(parsed) = tokens.word(index + 1).and_then(parse_usize) else {
                console::write(command);
                console::write(b": invalid line count\r\n");
                return false;
            };
            count = parsed;
            index += 2;
            continue;
        }
        if word.len() >= 2 && word[0] == b'-' && word[1..].iter().all(u8::is_ascii_digit) {
            let Some(parsed) = parse_usize(&word[1..]) else {
                console::write(command);
                console::write(b": invalid line count\r\n");
                return false;
            };
            count = parsed;
            index += 1;
            continue;
        }
        break;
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

fn conditional_tokens(shell: &Shell, tokens: &TokenList, end: usize) -> bool {
    let mut storage = [[0u8; MAX_LINE_LENGTH]; MAX_WORDS];
    let mut lengths = [0usize; MAX_WORDS];
    let mut words = [b"".as_slice(); MAX_WORDS];
    let count = end.min(tokens.count);
    for index in 0..count {
        lengths[index] = expand_token(shell, tokens, index, &mut storage[index]);
    }
    for index in 0..count {
        words[index] = &storage[index][..lengths[index]];
    }
    conditional_words(shell, &words[..count])
}

fn test_tokens(shell: &Shell, tokens: &TokenList, end: usize) -> bool {
    let mut storage = [[0u8; MAX_LINE_LENGTH]; MAX_WORDS];
    let mut lengths = [0usize; MAX_WORDS];
    let mut count = 0usize;
    for index in 0..end.min(tokens.count) {
        lengths[count] = expand_token(shell, tokens, index, &mut storage[count]);
        count += 1;
    }
    let mut words = [b"".as_slice(); MAX_WORDS];
    for index in 0..count {
        words[index] = &storage[index][..lengths[index]];
    }
    test_words(shell, &words[..count])
}

fn conditional_words(shell: &Shell, words: &[&[u8]]) -> bool {
    if let Some(index) = words.iter().rposition(|word| *word == b"||") {
        return conditional_words(shell, &words[..index])
            || conditional_words(shell, &words[index + 1..]);
    }
    if let Some(index) = words.iter().rposition(|word| *word == b"&&") {
        return conditional_words(shell, &words[..index])
            && conditional_words(shell, &words[index + 1..]);
    }
    test_words(shell, words)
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
    valid_number: &mut bool,
) -> Option<([u8; MAX_LINE_LENGTH], usize)> {
    let mut output = [0u8; MAX_LINE_LENGTH];
    let mut length = 0usize;
    let mut argument = first_argument;
    loop {
        let pass_start = argument;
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
                    let expanded_length = expand_token(shell, tokens, argument, &mut expanded);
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
                        let expanded_length = expand_token(shell, tokens, argument, &mut expanded);
                        let value = match parse_i64(&expanded[..expanded_length]) {
                            Some(value) => value,
                            None => {
                                *valid_number = false;
                                0
                            }
                        };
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
        if argument == pass_start || argument >= tokens.count {
            break;
        }
    }
    Some((output, length))
}

fn token_has_unset_reference(shell: &Shell, tokens: &TokenList) -> bool {
    for index in 0..tokens.count {
        let Some(word) = tokens.word(index) else {
            continue;
        };
        let mut position = 0usize;
        while position < word.len() {
            if word[position] != b'$' || !tokens.expandable[index][position] {
                position += 1;
                continue;
            }
            position += 1;
            if position == word.len() {
                continue;
            }
            if word[position] == b'{' {
                let Some(close) = word[position + 1..]
                    .iter()
                    .position(|byte| *byte == b'}')
                    .map(|offset| position + 1 + offset)
                else {
                    continue;
                };
                let reference = &word[position + 1..close];
                if !reference.contains(&b':')
                    && !reference.contains(&b'-')
                    && !reference.contains(&b'+')
                    && !reference.contains(&b'=')
                    && !reference.contains(&b'?')
                {
                    let name = reference
                        .split(|byte| *byte == b'[')
                        .next()
                        .unwrap_or(reference);
                    if !name.is_empty()
                        && !matches!(name[0], b'@' | b'*' | b'#' | b'?' | b'!' | b'$' | b'-')
                        && !name[0].is_ascii_digit()
                        && shell.variable(name).is_none()
                        && shell.array(name).is_none()
                    {
                        return true;
                    }
                }
                position = close + 1;
                continue;
            }
            let start = position;
            if word[position].is_ascii_alphanumeric() || word[position] == b'_' {
                position += 1;
                while position < word.len()
                    && (word[position].is_ascii_alphanumeric() || word[position] == b'_')
                {
                    position += 1;
                }
                if !word[start].is_ascii_digit() && shell.variable(&word[start..position]).is_none()
                {
                    return true;
                }
            } else {
                position += 1;
            }
        }
    }
    false
}

fn expand_token(
    shell: &Shell,
    tokens: &TokenList,
    index: usize,
    output: &mut [u8; MAX_LINE_LENGTH],
) -> usize {
    let Some(word) = tokens.word(index) else {
        return 0;
    };
    expand_token_range(shell, tokens, index, 0, word.len(), output)
}

fn expand_token_range(
    shell: &Shell,
    tokens: &TokenList,
    index: usize,
    range_start: usize,
    range_end: usize,
    output: &mut [u8; MAX_LINE_LENGTH],
) -> usize {
    let Some(word) = tokens.word(index) else {
        return 0;
    };
    let mut length = 0usize;
    let mut start = range_start.min(word.len());
    let end = range_end.min(word.len());
    while start < end {
        if !tokens.expandable[index][start] {
            if !append_byte(output, &mut length, word[start]) {
                return length;
            }
            start += 1;
            continue;
        }
        let mut piece_end = start + 1;
        while piece_end < end && tokens.expandable[index][piece_end] {
            piece_end += 1;
        }
        let mut piece = [0u8; MAX_LINE_LENGTH];
        let piece_length = expand_variables(shell, &word[start..piece_end], &mut piece);
        if length + piece_length > output.len() {
            return length;
        }
        output[length..length + piece_length].copy_from_slice(&piece[..piece_length]);
        length += piece_length;
        start = piece_end;
    }
    length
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
        index += 1;
        match input[index] {
            b'?' => {
                let mut number = [0u8; 32];
                let number_length = format_decimal(shell.last_status, &mut number);
                if !append_bytes(output, &mut length, &number[..number_length]) {
                    break;
                }
                index += 1;
            }
            b'$' => {
                if !append_byte(output, &mut length, b'1') {
                    break;
                }
                index += 1;
            }
            b'#' => {
                let mut number = [0u8; 32];
                let number_length =
                    format_decimal(shell.current_frame().positional_count as i64, &mut number);
                if !append_bytes(output, &mut length, &number[..number_length]) {
                    break;
                }
                index += 1;
            }
            b'@' | b'*' => {
                for position in 1..=shell.current_frame().positional_count {
                    if position != 1 && !append_byte(output, &mut length, b' ') {
                        break;
                    }
                    if let Some(value) = shell.positional(position) {
                        if !append_bytes(output, &mut length, value) {
                            break;
                        }
                    }
                }
                index += 1;
            }
            b'{' => {
                index += 1;
                let start = index;
                while index < input.len() && input[index] != b'}' {
                    index += 1;
                }
                if index >= input.len() {
                    if !append_byte(output, &mut length, b'$') {
                        break;
                    }
                    index = start - 1;
                    continue;
                }
                let expression = &input[start..index];
                index += 1;
                if let Some((array_name, index_text)) = expression
                    .strip_suffix(b"]")
                    .and_then(|expression| expression.rsplit_once(|&byte| byte == b'['))
                {
                    if let (Some(element), Some(element_index)) =
                        (shell.array(array_name), parse_usize(index_text))
                    {
                        if let Some(value) = element.values.get(element_index) {
                            if element.present[element_index] {
                                if !append_bytes(output, &mut length, value.as_slice()) {
                                    break;
                                }
                                continue;
                            }
                        }
                    }
                }
                if let Some(name) = expression.strip_prefix(b"#") {
                    let value = if name == b"@" || name == b"*" {
                        shell.current_frame().positional_count
                    } else if let Some(digits) = name.first().filter(|digit| digit.is_ascii_digit())
                    {
                        shell
                            .positional(usize::from(digits - b'0'))
                            .map_or(0, |value| value.len())
                    } else if let Some(array_name) = name.strip_suffix(b"[@]") {
                        shell.array(array_name).map_or(0, |array| {
                            array.present[..array.value_count]
                                .iter()
                                .filter(|present| **present)
                                .count()
                        })
                    } else {
                        shell
                            .variable(name)
                            .map_or(0, |variable| variable.value.length)
                    };
                    let mut number = [0u8; 32];
                    let number_length = format_decimal(value as i64, &mut number);
                    if !append_bytes(output, &mut length, &number[..number_length]) {
                        break;
                    }
                    continue;
                }
                let (name, fallback, alternate) =
                    if let Some((name, fallback)) = split_once_bytes(expression, b":-") {
                        (name, Some(fallback), None)
                    } else if let Some((name, fallback)) = split_once_bytes(expression, b"-") {
                        (name, Some(fallback), None)
                    } else if let Some((name, alternate)) = split_once_bytes(expression, b":+") {
                        (name, None, Some(alternate))
                    } else if let Some((name, alternate)) = split_once_bytes(expression, b"+") {
                        (name, None, Some(alternate))
                    } else {
                        (expression, None, None)
                    };
                let array_values = name.strip_suffix(b"[@]");
                let scalar_name = array_values.unwrap_or(name);
                let empty = if let Some(array_name) = array_values {
                    shell
                        .array(array_name)
                        .is_none_or(|array| array.value_count == 0)
                } else if let Some(digits) =
                    scalar_name.first().filter(|digit| digit.is_ascii_digit())
                {
                    shell
                        .positional(usize::from(digits - b'0'))
                        .is_none_or(|value| value.is_empty())
                } else {
                    shell
                        .variable(scalar_name)
                        .is_none_or(|variable| variable.value.length == 0)
                };
                let value = if empty && fallback.is_some() {
                    fallback.unwrap_or(b"")
                } else if !empty && alternate.is_some() {
                    alternate.unwrap_or(b"")
                } else if let Some(array_name) = array_values {
                    if let Some(array) = shell.array(array_name) {
                        let mut emitted = false;
                        for (_, item) in array.values[..array.value_count]
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| array.present[*index])
                        {
                            if emitted && !append_byte(output, &mut length, b' ') {
                                break;
                            }
                            if !append_bytes(output, &mut length, item.as_slice()) {
                                break;
                            }
                            emitted = true;
                        }
                    }
                    continue;
                } else if let Some(digits) =
                    scalar_name.first().filter(|digit| digit.is_ascii_digit())
                {
                    shell.positional(usize::from(digits - b'0')).unwrap_or(b"")
                } else {
                    shell
                        .variable(scalar_name)
                        .map_or(b"".as_slice(), |variable| variable.value.as_slice())
                };
                if !append_bytes(output, &mut length, value) {
                    break;
                }
            }
            byte if byte.is_ascii_digit() => {
                if let Some(value) = shell.positional(usize::from(byte - b'0')) {
                    if !append_bytes(output, &mut length, value) {
                        break;
                    }
                }
                index += 1;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                while index < input.len()
                    && (input[index].is_ascii_alphanumeric() || input[index] == b'_')
                {
                    index += 1;
                }
                let name = &input[start..index];
                if let Some(value) = shell.variable(name) {
                    if !append_bytes(output, &mut length, value.value.as_slice()) {
                        break;
                    }
                }
            }
            _ => {
                if !append_byte(output, &mut length, b'$') {
                    break;
                }
                if !append_byte(output, &mut length, input[index]) {
                    break;
                }
                index += 1;
            }
        }
    }
    length
}

fn split_once_bytes<'a>(input: &'a [u8], separator: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    if separator.is_empty() {
        return None;
    }
    let index = input
        .windows(separator.len())
        .position(|window| window == separator)?;
    Some((&input[..index], &input[index + separator.len()..]))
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

fn print_numbered_lines(data: &[u8]) {
    let text = data.strip_suffix(b"\n").unwrap_or(data);
    for (index, line) in text.split(|&byte| byte == b'\n').enumerate() {
        write_padded_number(index as u64 + 1, 6);
        console::write(b"\t");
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

fn program_source(program: &parse::Program) -> &[u8] {
    &program.source[..program.source_length]
}

fn assignment_parts(word: &[u8]) -> Option<(&[u8], &[u8])> {
    let (name, value) = word.split_once(|&byte| byte == b'=')?;
    let valid_target = valid_name(name)
        || name
            .strip_suffix(b"]")
            .and_then(|name| name.rsplit_once(|&byte| byte == b'['))
            .is_some_and(|(name, index)| valid_name(name) && parse_usize(index).is_some());
    valid_target.then_some((name, value))
}

fn has_redirection(line: &[u8]) -> bool {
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
            b'<' | b'>' if quote == 0 => return true,
            _ => {}
        }
    }
    false
}

fn expand_globs(
    shell: &Shell,
    word: &[u8],
    output: &mut [[u8; MAX_WORD_LENGTH]; MAX_WORDS],
) -> usize {
    if !word.iter().any(|byte| matches!(byte, b'*' | b'?' | b'[')) {
        if word.len() <= MAX_WORD_LENGTH {
            output[0][..word.len()].copy_from_slice(word);
            return 1;
        }
        return 0;
    }
    let slash = word.iter().rposition(|byte| *byte == b'/');
    let (directory, prefix, pattern) = if let Some(index) = slash {
        let directory = if index == 0 {
            b"/".as_slice()
        } else {
            &word[..index]
        };
        (directory, &word[..index + 1], &word[index + 1..])
    } else {
        (shell.current_directory(), &[][..], word)
    };
    let mut path = [0u8; MAX_LINE_LENGTH];
    let path_length = if directory == shell.current_directory() && slash.is_none() {
        path[..directory.len()].copy_from_slice(directory);
        directory.len()
    } else {
        let Some((resolved, length)) = resolve_path(shell, directory) else {
            return copy_glob_fallback(shell, word, output);
        };
        path[..length].copy_from_slice(&resolved[..length]);
        length
    };
    let directory = &path[..path_length];
    let Some((entries, count)) = vfs::directory_entries(directory) else {
        return copy_glob_fallback(shell, word, output);
    };
    let mut matches = 0usize;
    for entry in &entries[..count] {
        let name = &entry.name[..entry.name_length];
        if wildcard_match(pattern, name) && prefix.len() + name.len() <= MAX_WORD_LENGTH {
            let candidate = &mut output[matches];
            candidate[..prefix.len()].copy_from_slice(prefix);
            candidate[prefix.len()..prefix.len() + name.len()].copy_from_slice(name);
            matches += 1;
            if matches == MAX_WORDS {
                break;
            }
        }
    }
    if matches == 0 && !shell.options.nullglob {
        return copy_glob_fallback(shell, word, output);
    }
    matches
}

fn copy_glob_fallback(
    shell: &Shell,
    word: &[u8],
    output: &mut [[u8; MAX_WORD_LENGTH]; MAX_WORDS],
) -> usize {
    if shell.options.nullglob || word.len() > MAX_WORD_LENGTH {
        0
    } else {
        output[0][..word.len()].copy_from_slice(word);
        1
    }
}

fn wildcard_match(pattern: &[u8], text: &[u8]) -> bool {
    let mut pattern_index = 0usize;
    let mut text_index = 0usize;
    let mut star = None;
    let mut retry = 0usize;
    while text_index < text.len() {
        if pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
            star = Some(pattern_index);
            pattern_index += 1;
            retry = text_index;
            continue;
        }
        let (matched, consumed) = if pattern_index < pattern.len() {
            match pattern[pattern_index] {
                b'?' => (true, 1),
                b'[' => character_class(&pattern[pattern_index + 1..], text[text_index])
                    .map(|(matched, used)| (matched, used + 1))
                    .unwrap_or((false, 1)),
                byte => (byte == text[text_index], 1),
            }
        } else {
            (false, 0)
        };
        if matched {
            pattern_index += consumed;
            text_index += 1;
        } else if let Some(star_index) = star {
            retry += 1;
            text_index = retry;
            pattern_index = star_index + 1;
        } else {
            return false;
        }
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

fn character_class(pattern: &[u8], byte: u8) -> Option<(bool, usize)> {
    let close = pattern.iter().position(|value| *value == b']')?;
    let (mut pattern, negate) = if pattern.first() == Some(&b'!') {
        (&pattern[1..close], true)
    } else {
        (&pattern[..close], false)
    };
    let mut matched = false;
    while let Some((&first, rest)) = pattern.split_first() {
        if rest.len() >= 2 && rest[0] == b'-' {
            matched |= first <= byte && byte <= rest[1];
            pattern = &rest[2..];
        } else {
            matched |= first == byte;
            pattern = rest;
        }
    }
    Some((matched != negate, close + 1))
}

#[cfg(test)]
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

fn history_number(bytes: &[u8]) -> Option<usize> {
    if let Some(number) = parse_usize(bytes) {
        return Some(number);
    }
    parse_i64(bytes).and_then(|number| usize::try_from(-number).ok())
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
    quoted: [bool; MAX_WORDS],
    expandable: [[bool; MAX_WORD_LENGTH]; MAX_WORDS],
    count: usize,
    invalid: bool,
}

impl TokenList {
    const fn new() -> Self {
        Self {
            bytes: [[0; MAX_WORD_LENGTH]; MAX_WORDS],
            lengths: [0; MAX_WORDS],
            quoted: [false; MAX_WORDS],
            expandable: [[true; MAX_WORD_LENGTH]; MAX_WORDS],
            count: 0,
            invalid: false,
        }
    }

    fn word(&self, index: usize) -> Option<&[u8]> {
        if index < self.count {
            Some(&self.bytes[index][..self.lengths[index]])
        } else {
            None
        }
    }

    fn push_word(&mut self, word: &[u8], quoted: bool) -> bool {
        if self.count == MAX_WORDS || word.len() > MAX_WORD_LENGTH {
            return false;
        }
        self.bytes[self.count][..word.len()].copy_from_slice(word);
        self.lengths[self.count] = word.len();
        self.quoted[self.count] = quoted;
        self.expandable[self.count][..word.len()].fill(true);
        self.count += 1;
        true
    }

    fn words(&self, start: usize, end: usize) -> impl Iterator<Item = &[u8]> + '_ {
        let end = end.min(self.count).max(start);
        (start..end).map(move |index| &self.bytes[index][..self.lengths[index]])
    }
}

fn tokenize(line: &[u8]) -> TokenList {
    let mut tokens = TokenList::new();
    let mut quote = 0u8;
    let mut escaped = false;
    let mut started = false;
    for &byte in line {
        if escaped {
            tokens.quoted[tokens.count] = true;
            if byte != b'\n' {
                mark_token_expandable(&mut tokens, false);
                if !push_token_byte(&mut tokens, byte) {
                    break;
                }
                started = true;
            }
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if quote != b'\'' => {
                escaped = true;
                tokens.quoted[tokens.count] = true;
            }
            b'\'' | b'"' if quote == 0 => {
                quote = byte;
                tokens.quoted[tokens.count] = true;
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
                mark_token_expandable(&mut tokens, quote != b'\'');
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

fn mark_token_expandable(tokens: &mut TokenList, expandable: bool) {
    if tokens.count < MAX_WORDS && tokens.lengths[tokens.count] < MAX_WORD_LENGTH {
        tokens.expandable[tokens.count][tokens.lengths[tokens.count]] = expandable;
    }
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

const BUILTIN_NAMES: &[&[u8]] = &[
    b"help",
    b":",
    b"true",
    b"false",
    b"echo",
    b"printf",
    b"pwd",
    b"cd",
    b"pushd",
    b"popd",
    b"dirs",
    b"ls",
    b"cat",
    b"head",
    b"tail",
    b"wc",
    b"grep",
    b"test",
    b"[",
    b"[[",
    b"]]",
    b"uname",
    b"date",
    b"whoami",
    b"free",
    b"clear",
    b"export",
    b"readonly",
    b"declare",
    b"typeset",
    b"unset",
    b"set",
    b"env",
    b"printenv",
    b"alias",
    b"unalias",
    b"history",
    b"fc",
    b"enable",
    b"builtin",
    b"type",
    b"command",
    b"eval",
    b".",
    b"source",
    b"read",
    b"let",
    b"umask",
    b"ulimit",
    b"times",
    b"time",
    b"hash",
    b"install",
    b"update",
    b"upgrade",
    b"wifi",
    b"dhcp",
    b"ssh",
    b"run-init",
    b"safe_mode",
    b"jobs",
    b"fg",
    b"bg",
    b"wait",
    b"disown",
    b"suspend",
    b"coproc",
    b"kill",
    b"exit",
    b"logout",
    b"exec",
    b"if",
    b"then",
    b"else",
    b"elif",
    b"fi",
    b"for",
    b"while",
    b"until",
    b"do",
    b"done",
    b"case",
    b"esac",
    b"select",
    b"function",
    b"{",
    b"}",
    b"break",
    b"continue",
    b"return",
    b"shift",
    b"getopts",
    b"mapfile",
    b"readarray",
    b"local",
    b"caller",
    b"trap",
    b"shopt",
    b"complete",
    b"compgen",
    b"compopt",
    b"bind",
    b"mkdir",
    b"rmdir",
    b"rm",
    b"touch",
    b"cp",
    b"mv",
    b"ln",
    b"chmod",
    b"chown",
    b"dd",
    b"tee",
    b"hostname",
    b"id",
    b"groups",
    b"which",
    b"seq",
    b"basename",
    b"dirname",
    b"sort",
    b"uniq",
    b"cut",
    b"find",
    b"sleep",
    b"nano",
];

const HELP_EXTRA_NAMES: &[&[u8]] = &[b"!", b"((", b"{", b"variables"];

fn is_builtin(name: &[u8]) -> bool {
    BUILTIN_NAMES.contains(&name)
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
        contains_ascii_case, contains_pipeline, format_decimal, format_unsigned, help_topic,
        is_builtin, memory_unit, parse_i64, parse_seconds, print_prompt, redraw_line, resolve_path,
        split_command, test_expression, tokenize, uname_value, version, InputAction, SerialInput,
        Shell, BUILTIN_NAMES, HELP_EXTRA_NAMES, MAX_HISTORY, MAX_LINE_LENGTH, MAX_WORD_LENGTH,
    };
    use crate::{console, keyboard::KeyEvent};

    #[test]
    fn shell_stack_usage_fits_the_kernel_stack() {
        let required = core::mem::size_of::<Shell>() * 4
            + core::mem::size_of::<super::parse::Program>() * 8
            + 16 * 1024;
        assert!(
            required <= crate::memory::KERNEL_STACK_SIZE,
            "shell stack requires {required} bytes, kernel stack has {}",
            crate::memory::KERNEL_STACK_SIZE
        );
    }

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
        assert_eq!(
            console::take_output(),
            b"\rLibraryOS / > long \rLibraryOS / > lo"
        );
    }

    #[test]
    fn prompt_shows_the_current_directory() {
        let mut shell = Shell::new();
        console::clear();
        print_prompt(&mut shell);
        assert_eq!(console::take_output(), b"LibraryOS / > ");

        shell.set_current_directory(b"/test");
        console::clear();
        print_prompt(&mut shell);
        assert_eq!(console::take_output(), b"LibraryOS /test/ > ");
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
        assert!(tokenize(b"echo \"hello world\"").quoted[1]);
        assert!(!tokenize(b"echo hello").quoted[1]);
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
    fn read_field_assignment_supports_names_arrays_and_reply() {
        let mut shell = Shell::new();
        let names = [b"first".as_slice(), b"rest"];
        assert!(shell.store_read_fields(b"alpha beta gamma", &names, None));
        assert_eq!(shell.variable(b"first").unwrap().value.as_slice(), b"alpha");
        assert_eq!(
            shell.variable(b"rest").unwrap().value.as_slice(),
            b"beta gamma"
        );
        assert!(shell.store_read_fields(b"one two three", &[], Some(b"items")));
        let array = shell.array(b"items").unwrap();
        assert_eq!(array.value_count, 3);
        assert_eq!(array.values[0].as_slice(), b"one");
        assert_eq!(array.values[2].as_slice(), b"three");
        assert!(shell.store_read_fields(b"whole line", &[], None));
        assert_eq!(
            shell.variable(b"REPLY").unwrap().value.as_slice(),
            b"whole line"
        );
    }

    #[test]
    fn read_and_select_consume_scripted_input() {
        console::take_output();
        console::clear_input();
        let mut shell = Shell::new();
        console::push_input(b"alpha beta gamma\r");
        assert!(shell.execute_line(b"read first rest"));
        assert_eq!(console::take_output(), b"alpha beta gamma\r\n");
        assert_eq!(shell.variable(b"first").unwrap().value.as_slice(), b"alpha");
        assert_eq!(
            shell.variable(b"rest").unwrap().value.as_slice(),
            b"beta gamma"
        );
        console::push_input(b"one two three\r");
        assert!(shell.execute_line(b"read -a items"));
        assert_eq!(shell.array(b"items").unwrap().value_count, 3);
        console::take_output();
        console::push_input(b"2\r");
        assert!(shell
            .execute_line(b"select choice in alpha beta; do echo \"$choice:$REPLY\"; break; done"));
        assert_eq!(
            console::take_output(),
            b"1) alpha\r\n2) beta\r\n#? 2\r\nbeta:2\r\n"
        );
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
        assert_eq!(uname_value(b"-r"), Some(version::VERSION));
        assert_eq!(uname_value(b"-m"), Some(b"x86_64".as_slice()));
        assert_eq!(uname_value(b"-a"), Some(version::UNAME_ALL));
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
            b"shell: syntax error or incomplete input\r\n"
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
    fn conditionals_loops_and_case_execute_from_the_ast() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"if true; then echo yes; else echo no; fi"));
        assert_eq!(console::take_output(), b"yes\r\n");
        assert!(shell.execute_line(b"if false; then echo bad; elif true; then echo elif; fi"));
        assert_eq!(console::take_output(), b"elif\r\n");
        assert!(shell.execute_line(b"for item in one two; do echo $item; done"));
        assert_eq!(console::take_output(), b"one\r\ntwo\r\n");
        assert!(shell.execute_line(b"n=0; while [ $n -lt 3 ]; do echo $n; let n++; done"));
        assert_eq!(console::take_output(), b"0\r\n1\r\n2\r\n");
        assert!(shell.execute_line(
            b"case two in one) echo bad ;; two|three) echo hit ;; *) echo miss ;; esac"
        ));
        assert_eq!(console::take_output(), b"hit\r\n");
        assert!(shell.execute_line(b"false && echo bad; true || echo bad; ! false"));
        assert!(console::take_output().is_empty());
        assert_eq!(shell.last_status, 0);
    }

    #[test]
    fn functions_use_positionals_local_scopes_and_return_status() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"greet() { local value=inner; echo \"$1:$value\"; return 7; }"));
        assert!(shell.execute_line(b"value=outer; greet argument"));
        assert_eq!(console::take_output(), b"argument:inner\r\n");
        assert_eq!(shell.last_status, 7);
        assert_eq!(shell.variable(b"value").unwrap().value.as_slice(), b"outer");
        assert!(shell.variable(b"value").unwrap().scope <= 1);
        assert!(shell.execute_line(b"type greet"));
        assert_eq!(console::take_output(), b"greet is a function\r\n");
        assert!(shell.execute_line(b"copyarg() { local x=$1; echo \"$x\"; }; copyarg 42"));
        assert_eq!(console::take_output(), b"42\r\n");
    }

    #[test]
    fn arithmetic_assignments_arrays_and_expansion_work() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"let a=2+3*4"));
        assert_eq!(shell.variable(b"a").unwrap().value.as_slice(), b"14");
        assert!(shell.execute_line(b"((a += 2))"));
        assert_eq!(shell.variable(b"a").unwrap().value.as_slice(), b"16");
        assert!(shell.execute_line(b"declare -a items; items[0]=alpha; items[1]=beta"));
        assert!(shell.execute_line(b"echo ${#items[@]} ${items[1]} ${missing:-fallback}"));
        assert_eq!(console::take_output(), b"2 beta fallback\r\n");
        assert!(shell.execute_line(b"for ((i=0; i<3; i++)); do echo $i; done"));
        assert_eq!(console::take_output(), b"0\r\n1\r\n2\r\n");
        assert!(shell.execute_line(b"for ((i=0; 2; i++)); do echo $i; ((i==1)) && break; done"));
        assert_eq!(console::take_output(), b"0\r\n1\r\n");
        assert!(shell.execute_line(b"for ((i=0;;i++)); do echo $i; ((i==1)) && break; done"));
        assert_eq!(console::take_output(), b"0\r\n1\r\n");
    }

    #[test]
    fn quoted_globs_and_positional_lists_preserve_word_boundaries() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"cd /etc"));
        assert!(shell.execute_line(b"for item in \"os-*\"; do echo \"[$item]\"; done"));
        assert_eq!(console::take_output(), b"[os-*]\r\n");
        assert!(shell.execute_line(b"for item in os-*; do echo \"[$item]\"; done"));
        assert_eq!(console::take_output(), b"[os-release]\r\n");
        assert!(shell.execute_line(
            b"walk() { for item in \"$@\"; do echo \"[$item]\"; done; }; walk \"a b\" c"
        ));
        assert_eq!(console::take_output(), b"[a b]\r\n[c]\r\n");
        assert!(shell.execute_line(
            b"join() { for item in \"$*\"; do echo \"[$item]\"; done; }; join \"a b\" c"
        ));
        assert_eq!(console::take_output(), b"[a b c]\r\n");
    }

    #[test]
    fn incomplete_input_waits_for_continuation_lines() {
        console::take_output();
        let mut shell = Shell::new();
        for &byte in b"if true; then" {
            shell.input(byte);
        }
        shell.input(b'\r');
        assert!(shell.execute_current());
        assert_eq!(shell.pending_length, 14);
        for &byte in b"echo continued" {
            shell.input(byte);
        }
        shell.input(b'\r');
        assert!(shell.execute_current());
        assert_eq!(shell.pending_length, 30);
        for &byte in b"fi" {
            shell.input(byte);
        }
        shell.input(b'\r');
        assert!(shell.execute_current());
        assert_eq!(shell.pending_length, 0);
        assert_eq!(console::take_output(), b"continued\r\n");
    }

    #[test]
    fn unsupported_process_syntax_has_explicit_diagnostics() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"echo hi | cat"));
        assert_eq!(shell.last_status, 2);
        assert_eq!(
            console::take_output(),
            b"shell: pipelines are not supported by the single-process kernel\r\n"
        );
        assert!(shell.execute_line(b"echo hi > file"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"shell: redirection is unavailable on the read-only filesystem\r\n"
        );
        assert!(shell.execute_line(b"sleep 1 &"));
        assert_eq!(shell.last_status, 2);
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

    #[test]
    fn safe_mode_requires_live_shell_and_blocks_kernel_transitions() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"safe_mode"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"safe_mode: only available in the live UEFI shell\r\n"
        );
        shell.live = true;
        shell.safe_mode = true;
        assert!(shell.execute_line(b"run-init"));
        assert_eq!(shell.last_status, 1);
        assert!(!shell.start_kernel);
        assert_eq!(
            console::take_output(),
            b"run-init: disabled in LibraryOS Safe Mode\r\n"
        );
        assert!(shell.execute_line(b"install"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"install: disabled in LibraryOS Safe Mode\r\n"
        );
        assert!(shell.execute_line(b"update"));
        assert_eq!(shell.last_status, 1);
        assert!(shell.execute_line(b"upgrade"));
        assert_eq!(shell.last_status, 1);
        console::take_output();
        shell.safe_mode = true;
        assert!(shell.execute_line(b"safe_mode"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(
            console::take_output(),
            b"safe_mode: already in Safe Mode; reboot to leave\r\n"
        );
        shell.safe_mode = false;
        assert!(shell.execute_line(b"safe_mode"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"LibraryOS: rebooting into Safe Mode (low memory, ASCII shell only)\r\n\
safe_mode: cannot write the boot flag to NVRAM\r\n"
        );
        assert!(is_builtin(b"safe_mode"));
    }

    #[test]
    fn update_and_upgrade_are_registered_builtins() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"update --help"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"upgrade --help"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"update"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"upgrade"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"update one two"));
        assert_eq!(shell.last_status, 2);
        assert!(shell.execute_line(b"wifi --help"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"wifi status"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"dhcp --help"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"dhcp extra"));
        assert_eq!(shell.last_status, 2);
        console::take_output();
        assert!(shell.execute_line(b"dhcp"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(
            console::take_output(),
            b"dhcp: lease acquired\r\n\
             dhcp: client address: 10.0.2.15\r\n\
             dhcp: subnet mask:     255.255.255.0\r\n\
             dhcp: router:          10.0.2.2\r\n\
             dhcp: dns server:      10.0.2.3\r\n"
        );
        assert!(is_builtin(b"update"));
        assert!(is_builtin(b"upgrade"));
        assert!(is_builtin(b"wifi"));
        assert!(is_builtin(b"dhcp"));
        assert!(is_builtin(b"ssh"));
    }

    #[test]
    fn ssh_builtin_reports_usage_and_forwards_targets() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"ssh --help"));
        assert_eq!(shell.last_status, 0);
        assert_eq!(
            console::take_output(),
            b"ssh: connect to a host with SSH-2.0\r\nusage: ssh [user@]host[:port]\r\n"
        );
        assert!(shell.execute_line(b"ssh"));
        assert_eq!(shell.last_status, 2);
        console::take_output();
        assert!(shell.execute_line(b"ssh user@example.test"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"ssh: resolving user@example.test\r\n"
        );
    }

    #[test]
    fn quote_and_escape_provenance_controls_expansion() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(
            b"name=world; echo '$name' \\$name \"$name\"; literal='$name'; echo \"$literal\""
        ));
        assert_eq!(console::take_output(), b"$name $name world\r\n$name\r\n");
        assert!(shell.execute_line(b"printf '%s\\n' '$name' \"$name\""));
        assert_eq!(console::take_output(), b"$name\nworld\n");
        assert!(shell.execute_line(b"name=world; test '$name' = '$name'"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"test \\$name = '$name'"));
        assert_eq!(shell.last_status, 0);
    }

    #[test]
    fn unquoted_expansion_splits_fields_and_globs_with_prefixes() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(
            b"words='a  b\tc'; for item in $words; do printf '[%s]' \"$item\"; done"
        ));
        assert_eq!(console::take_output(), b"[a][b][c]");
        assert!(shell.execute_line(b"for path in /etc/*; do printf '[%s]' \"$path\"; done"));
        let output = console::take_output();
        assert!(output.starts_with(b"[/etc/os-release]"));
        assert!(!output.starts_with(b"[os-release]"));
    }

    #[test]
    fn no_in_loops_and_sparse_arrays_follow_word_boundaries() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(
            shell.execute_line(b"set -- 'a b' '' c; for item; do printf '[%s]' \"$item\"; done")
        );
        assert_eq!(console::take_output(), b"[a b][][c]");
        assert!(shell.execute_line(
            b"items[0]=zero; items[2]=two; unset items[0]; echo ${#items[@]}:${items[2]}"
        ));
        assert_eq!(console::take_output(), b"1:two\r\n");
        assert!(shell.execute_line(b"for item in; do echo bad; done; echo $?"));
        assert_eq!(console::take_output(), b"0\r\n");
    }

    #[test]
    fn loop_completion_status_and_nested_break_counts_are_preserved() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"while false; do :; done; echo $?"));
        assert_eq!(console::take_output(), b"0\r\n");
        assert!(shell.execute_line(b"while true; do false; break; done; echo $?"));
        assert_eq!(console::take_output(), b"0\r\n");
        assert!(shell.execute_line(b"for ((i=0; 0; i++)); do :; done; echo $?"));
        assert_eq!(console::take_output(), b"0\r\n");
        assert!(shell.execute_line(
            b"for outer in 1 2; do for inner in a b; do break 2; done; echo bad; done; echo ok"
        ));
        assert_eq!(console::take_output(), b"ok\r\n");
    }

    #[test]
    fn getopts_tracks_clusters_arguments_and_silent_errors() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"getopts :a:b: opt -a one -b two -- tail"));
        assert_eq!(shell.variable(b"opt").unwrap().value.as_slice(), b"a");
        assert_eq!(shell.variable(b"OPTARG").unwrap().value.as_slice(), b"one");
        assert!(shell.execute_line(b"getopts :a:b: opt -a one -b two -- tail"));
        assert_eq!(shell.variable(b"opt").unwrap().value.as_slice(), b"b");
        assert_eq!(shell.variable(b"OPTARG").unwrap().value.as_slice(), b"two");
        assert!(shell.execute_line(b"getopts :a:b: opt -a one -b two -- tail"));
        assert_eq!(shell.last_status, 1);
        assert!(shell.execute_line(b"OPTIND=1; getopts :ab opt -x"));
        assert_eq!(shell.variable(b"opt").unwrap().value.as_slice(), b"?");
        assert_eq!(shell.variable(b"OPTARG").unwrap().value.as_slice(), b"x");
    }

    #[test]
    fn shell_options_have_observable_behavior() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"set -- keep; set -e; set -o errexit"));
        assert_eq!(shell.positional(1), Some(b"keep".as_slice()));
        assert!(!shell.execute_line(b"false; echo bad"));
        assert_eq!(shell.last_status, 1);
        assert!(console::take_output().ends_with(b"errexit\r\n"));

        let mut shell = Shell::new();
        assert!(shell.execute_line(b"set -e; if false; then :; fi; echo ok"));
        assert_eq!(console::take_output(), b"ok\r\n");
        assert!(shell.execute_line(b"set +e; set -u; echo $definitely_missing"));
        assert_eq!(shell.last_status, 2);
        assert_eq!(console::take_output(), b"shell: unset variable\r\n");
        assert!(shell.execute_line(b"set +u; set -a; exported_assignment=yes"));
        assert!(shell.variable(b"exported_assignment").unwrap().exported);
    }

    #[test]
    fn every_builtin_and_grammar_topic_has_help() {
        for name in BUILTIN_NAMES.iter().chain(HELP_EXTRA_NAMES.iter()) {
            assert!(help_topic(name).is_some(), "missing help for {:?}", name);
        }
    }

    #[test]
    fn conditional_commands_arithmetic_substitution_and_help_topics_work() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"[[ 1 -eq 1 && 2 -eq 2 ]]"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"[[ 1 -eq 2 || 2 -eq 2 ]]"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"x=3; echo $((x + 4)) \"$((x * 2))\" '$((x + 9))'"));
        assert_eq!(console::take_output(), b"7 6 $((x + 9))\r\n");
        assert!(shell.execute_line(b"echo arith:$((x*7)) suffix:$((x))tail"));
        assert_eq!(console::take_output(), b"arith:21 suffix:3tail\r\n");
        assert!(shell.execute_line(b"echo ab\\\ncd"));
        assert_eq!(console::take_output(), b"abcd\r\n");
        assert!(shell.execute_line(b"help for"));
        assert!(console::take_output().starts_with(b"for NAME"));
        assert!(shell.execute_line(b"help -d 'ec*'"));
        assert!(console::take_output().starts_with(b"echo\techo "));
        assert!(shell.execute_line(b"help -m variables"));
        assert!(
            console::take_output().starts_with(b"LibraryOS help: variables\r\nShell variables:")
        );
        assert!(shell.execute_line(b"help -s jobs"));
        assert!(console::take_output().starts_with(b"No jobs are available"));
        assert!(shell.execute_line(b"help does-not-exist"));
        assert_eq!(shell.last_status, 1);
        console::take_output();
        assert!(shell.execute_line(b"time -p echo timed"));
        assert_eq!(
            console::take_output(),
            b"timed\r\nshell: time measurement is not available\r\n"
        );
    }

    #[test]
    fn source_files_receive_positionals_and_propagate_return_and_exit() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"source /tmp/libraryos-source-return.sh 'two words'"));
        assert_eq!(console::take_output(), b"two words\r\n");
        assert_eq!(shell.last_status, 7);
        assert_eq!(shell.positional(1), None);
        assert!(shell.execute_line(b"return 3"));
        assert_eq!(shell.last_status, 1);
        assert!(!shell.execute_line(b"source /tmp/libraryos-source-exit.sh"));
        assert_eq!(shell.last_status, 4);
    }

    #[test]
    fn aliases_and_arithmetic_recursion_are_bounded() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"alias loop=loop"));
        assert!(shell.execute_line(b"loop"));
        assert_eq!(shell.last_status, 2);
        assert_eq!(
            console::take_output(),
            b"shell: alias expansion is too deep\r\n"
        );
        let unary = [b'!'; 128];
        assert!(super::arithmetic::evaluate(&unary, &mut shell).is_none());
    }

    #[test]
    fn nested_execution_cannot_bypass_the_step_budget() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"spin() { while true; do :; done; }"));
        assert!(!shell.execute_line(b"spin"));
        assert_eq!(shell.last_status, 124);
        assert_eq!(
            console::take_output(),
            b"shell: execution limit exceeded\r\n"
        );
    }

    #[test]
    fn option_queries_and_invalid_operands_return_status_two() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"shopt -q nullglob"));
        assert_eq!(shell.last_status, 1);
        assert!(shell.execute_line(b"shopt -s nullglob; shopt -q nullglob"));
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"enable -a"));
        assert!(console::take_output().is_empty());
        assert!(shell.execute_line(b"fc -s =bad"));
        assert_eq!(shell.last_status, 2);
        assert!(shell.execute_line(b"exit nope"));
        assert_eq!(shell.last_status, 2);
        assert!(shell.execute_line(b"set -- one; shift nope"));
        assert_eq!(shell.last_status, 2);
        assert!(shell.execute_line(b"printf '%d' nope"));
        assert_eq!(shell.last_status, 2);
    }

    #[test]
    fn identity_and_which_commands_report_root_and_command_paths() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"hostname"));
        assert_eq!(console::take_output(), b"LibraryOS\r\n");
        assert!(shell.execute_line(b"id"));
        assert_eq!(
            console::take_output(),
            b"uid=0(root) gid=0(root) groups=0(root)\r\n"
        );
        assert!(shell.execute_line(b"groups"));
        assert_eq!(console::take_output(), b"root\r\n");
        assert!(shell.execute_line(b"which ls"));
        assert_eq!(console::take_output(), b"ls: shell builtin\r\n");
        assert!(shell.execute_line(b"which libraryos"));
        assert_eq!(console::take_output(), b"/bin/libraryos\r\n");
        assert!(shell.execute_line(b"which missing"));
        assert_eq!(shell.last_status, 1);
        assert!(console::take_output().is_empty());
    }

    #[test]
    fn seq_basename_and_dirname_follow_coreutils_shapes() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"seq 3"));
        assert_eq!(console::take_output(), b"1\r\n2\r\n3\r\n");
        assert!(shell.execute_line(b"seq 1 2 7"));
        assert_eq!(console::take_output(), b"1\r\n3\r\n5\r\n7\r\n");
        assert!(shell.execute_line(b"seq 0"));
        assert!(console::take_output().is_empty());
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"seq x"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(console::take_output(), b"seq: invalid number\r\n");
        assert!(shell.execute_line(b"basename /etc/os-release"));
        assert_eq!(console::take_output(), b"os-release\r\n");
        assert!(shell.execute_line(b"basename /tmp/libraryos-source-return.sh .sh"));
        assert_eq!(console::take_output(), b"libraryos-source-return\r\n");
        assert!(shell.execute_line(b"basename /"));
        assert_eq!(console::take_output(), b"/\r\n");
        assert!(shell.execute_line(b"dirname /etc/os-release"));
        assert_eq!(console::take_output(), b"/etc\r\n");
        assert!(shell.execute_line(b"dirname file"));
        assert_eq!(console::take_output(), b".\r\n");
    }

    #[test]
    fn sort_uniq_and_cut_transform_vfs_lines() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"sort /etc/versions"));
        assert_eq!(
            console::take_output(),
            b"1.0\r\n1.0\r\n2.0\r\n2.0\r\n3.2\r\n"
        );
        assert!(shell.execute_line(b"sort -u /etc/versions"));
        assert_eq!(console::take_output(), b"1.0\r\n2.0\r\n3.2\r\n");
        assert!(shell.execute_line(b"sort -r /etc/versions"));
        assert_eq!(
            console::take_output(),
            b"3.2\r\n2.0\r\n2.0\r\n1.0\r\n1.0\r\n"
        );
        assert!(shell.execute_line(b"uniq /etc/versions"));
        assert_eq!(console::take_output(), b"3.2\r\n1.0\r\n2.0\r\n1.0\r\n");
        assert!(shell.execute_line(b"uniq -c /etc/versions"));
        assert_eq!(
            console::take_output(),
            b"1 3.2\r\n1 1.0\r\n2 2.0\r\n1 1.0\r\n"
        );
        assert!(shell.execute_line(b"uniq -d /etc/versions"));
        assert_eq!(console::take_output(), b"2.0\r\n");
        assert!(shell.execute_line(b"cut -d= -f1 /etc/os-release"));
        assert_eq!(console::take_output(), b"NAME\r\n");
        assert!(shell.execute_line(b"cut -d= -f2 /etc/os-release"));
        assert_eq!(console::take_output(), b"LibraryOS\r\n");
        assert!(shell.execute_line(b"cut -d\"=\" -f2 /etc/os-release"));
        assert_eq!(console::take_output(), b"LibraryOS\r\n");
        assert!(shell.execute_line(b"cut /etc/os-release"));
        assert_eq!(shell.last_status, 1);
    }

    #[test]
    fn find_walks_the_vfs_tree_with_filters() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"find / -type d"));
        assert_eq!(console::take_output(), b"/\r\n/etc\r\n");
        assert!(shell.execute_line(b"find / -type f"));
        assert_eq!(console::take_output(), b"/etc/os-release\r\n");
        assert!(shell.execute_line(b"find / -name \"os-release\""));
        assert_eq!(console::take_output(), b"/etc/os-release\r\n");
        assert!(shell.execute_line(b"find /etc"));
        assert_eq!(console::take_output(), b"/etc\r\n/etc/os-release\r\n");
        assert!(shell.execute_line(b"find / -type z"));
        assert_eq!(shell.last_status, 1);
    }

    #[test]
    fn cat_head_and_tail_support_numbering_and_short_counts() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"cat -n /etc/os-release"));
        assert_eq!(console::take_output(), b"     1\tNAME=LibraryOS\r\n");
        assert!(shell.execute_line(b"head -n 1 /etc/os-release"));
        assert_eq!(console::take_output(), b"NAME=LibraryOS\r\n");
        assert!(shell.execute_line(b"head -2 /etc/os-release"));
        assert_eq!(console::take_output(), b"NAME=LibraryOS\r\n");
        assert!(shell.execute_line(b"tail -1 /etc/os-release"));
        assert_eq!(console::take_output(), b"NAME=LibraryOS\r\n");
        assert!(shell.execute_line(b"head -0 /etc/os-release"));
        assert!(console::take_output().is_empty());
        assert!(shell.execute_line(b"head -n x /etc/os-release"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(console::take_output(), b"head: invalid line count\r\n");
        assert!(shell.execute_line(b"ls -l /etc"));
        assert_eq!(
            console::take_output(),
            b"-rw-r--r-- root root 15 os-release\r\n"
        );
        assert!(shell.execute_line(b"ls -l /"));
        assert_eq!(console::take_output(), b"drwxr-xr-x root root   - etc\r\n");
    }

    #[test]
    fn sleep_reports_zero_waits_and_invalid_intervals() {
        console::take_output();
        let mut shell = Shell::new();
        assert_eq!(parse_seconds(b"0"), Some(0));
        assert_eq!(parse_seconds(b"0.5"), Some(500_000));
        assert_eq!(parse_seconds(b"1.000001"), Some(1_000_001));
        assert_eq!(parse_seconds(b"0.1234567"), None);
        assert_eq!(parse_seconds(b"1x"), None);
        assert!(shell.execute_line(b"sleep 0"));
        assert_eq!(shell.last_status, 0);
        assert!(console::take_output().is_empty());
        assert!(shell.execute_line(b"sleep 0.0"));
        assert_eq!(shell.last_status, 0);
        assert!(console::take_output().is_empty());
        assert!(shell.execute_line(b"sleep 0.5"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(
            console::take_output(),
            b"sleep: timing is not available\r\n"
        );
        assert!(shell.execute_line(b"sleep x"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(console::take_output(), b"sleep: invalid time interval\r\n");
        assert!(shell.execute_line(b"sleep"));
        assert_eq!(shell.last_status, 1);
        assert_eq!(console::take_output(), b"sleep: missing operand\r\n");
    }

    #[test]
    fn nano_opens_a_new_buffer_on_missing_files_but_not_on_consoles() {
        console::take_output();
        let mut shell = Shell::new();
        assert!(shell.execute_line(b"nano"));
        assert_eq!(
            console::take_output(),
            b"nano: the editor needs a graphical console\r\n"
        );
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"nano /etc/missing"));
        assert_eq!(
            console::take_output(),
            b"nano: the editor needs a graphical console\r\n"
        );
        assert_eq!(shell.last_status, 0);
        assert!(shell.execute_line(b"nano /etc/os-release extra"));
        assert_eq!(console::take_output(), b"nano: too many file arguments\r\n");
        assert_eq!(shell.last_status, 2);
    }

    #[test]
    fn delete_and_page_keys_edit_and_are_ignored_for_history() {
        let mut shell = Shell::new();
        for &byte in b"abc" {
            shell.input(byte);
        }
        assert_eq!(shell.input_event(KeyEvent::Home), InputAction::Redraw);
        assert_eq!(shell.input_event(KeyEvent::Delete), InputAction::Redraw);
        assert_eq!(shell.line(), b"bc");
        assert_eq!(shell.input_event(KeyEvent::PageUp), InputAction::None);
        assert_eq!(shell.line(), b"bc");
        let mut input = SerialInput::new();
        let mut decoded = None;
        for &byte in b"\x1b[3~" {
            decoded = input.decode_serial(byte).or(decoded);
        }
        assert_eq!(decoded, Some(KeyEvent::Delete));
    }
}
