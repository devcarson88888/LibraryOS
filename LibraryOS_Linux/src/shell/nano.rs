use super::SerialInput;
use crate::{arch::x86_64, console, keyboard, uefi};

const NANO_TITLE: &[u8] = b"GNU nano 8.4";
const NANO_BUFFER_SIZE: usize = 48 * 1024;
const MAX_NAME_BYTES: usize = 96;
const MAX_MESSAGE_BYTES: usize = 96;
const MIN_VIEW_ROWS: usize = 4;
const TAB_WIDTH: usize = 4;
const NEW_BUFFER: &[u8] = b"New Buffer";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NanoRequest {
    None,
    Help,
    WriteOut,
    Search,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NanoAction {
    Continue,
    Exit,
}

pub struct NanoEditor {
    bytes: [u8; NANO_BUFFER_SIZE],
    length: usize,
    cursor: usize,
    column: usize,
    left_column: usize,
    top_line: usize,
    name: [u8; MAX_NAME_BYTES],
    name_length: usize,
    modified: bool,
    exit_armed: bool,
    last_was_cut: bool,
    cut: [u8; NANO_BUFFER_SIZE],
    cut_length: usize,
    message: [u8; MAX_MESSAGE_BYTES],
    message_length: usize,
    message_error: bool,
    request: NanoRequest,
}

impl NanoEditor {
    pub fn new(name: &[u8]) -> Self {
        let mut editor = Self {
            bytes: [0; NANO_BUFFER_SIZE],
            length: 0,
            cursor: 0,
            column: 0,
            left_column: 0,
            top_line: 0,
            name: [0; MAX_NAME_BYTES],
            name_length: 0,
            modified: false,
            exit_armed: false,
            last_was_cut: false,
            cut: [0; NANO_BUFFER_SIZE],
            cut_length: 0,
            message: [0; MAX_MESSAGE_BYTES],
            message_length: 0,
            message_error: false,
            request: NanoRequest::None,
        };
        let name_length = name.len().min(MAX_NAME_BYTES);
        editor.name[..name_length].copy_from_slice(&name[..name_length]);
        editor.name_length = name_length;
        editor
    }

    pub fn load(&mut self, data: &[u8]) -> bool {
        let mut index = 0usize;
        while index < data.len() {
            if data[index] == b'\r' && data.get(index + 1) == Some(&b'\n') {
                index += 1;
                continue;
            }
            if self.length == NANO_BUFFER_SIZE {
                self.set_message(b"[ Warning: file is truncated to fit memory ]", true);
                return true;
            }
            self.bytes[self.length] = data[index];
            self.length += 1;
            index += 1;
        }
        true
    }

    #[allow(dead_code)]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    #[allow(dead_code)]
    pub fn modified(&self) -> bool {
        self.modified
    }

    pub fn request(&self) -> NanoRequest {
        self.request
    }

    pub fn clear_request(&mut self) {
        self.request = NanoRequest::None;
    }

    pub fn message(&self) -> &[u8] {
        &self.message[..self.message_length]
    }

    #[allow(dead_code)]
    pub fn cursor_position(&self) -> (usize, usize) {
        (self.line_number(self.cursor), self.column_of(self.cursor))
    }

    pub fn handle_event(
        &mut self,
        event: keyboard::KeyEvent,
        view_rows: usize,
        width: usize,
    ) -> NanoAction {
        let action = match event {
            keyboard::KeyEvent::Byte(0x18) => self.request_exit(),
            keyboard::KeyEvent::Byte(0x0f) => {
                self.request = NanoRequest::WriteOut;
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x17) => {
                self.request = NanoRequest::Search;
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x07) => {
                self.request = NanoRequest::Help;
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x03) => {
                let mut buffer = [0u8; MAX_MESSAGE_BYTES];
                let mut length = 0usize;
                push_bytes(&mut buffer, &mut length, b"Line ");
                push_number(
                    &mut buffer,
                    &mut length,
                    self.line_number(self.cursor) as u64,
                );
                push_bytes(&mut buffer, &mut length, b"/");
                push_number(&mut buffer, &mut length, self.line_count() as u64);
                push_bytes(&mut buffer, &mut length, b"  Col ");
                push_number(&mut buffer, &mut length, self.column_of(self.cursor) as u64);
                self.set_message(&buffer[..length], false);
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x0b) => {
                self.cut_line();
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x15) => {
                self.paste();
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x19) => {
                self.page_up(view_rows);
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x16) => {
                self.page_down(view_rows);
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(0x04) => {
                self.remove_at();
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(b'\r') | keyboard::KeyEvent::Byte(b'\n') => {
                self.insert(b'\n');
                self.column = 0;
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(8) | keyboard::KeyEvent::Byte(127) => {
                self.remove_before();
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(b'\t') => {
                for _ in 0..TAB_WIDTH {
                    self.insert(b' ');
                }
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(byte @ 32..=126) => {
                self.insert(byte);
                NanoAction::Continue
            }
            keyboard::KeyEvent::Left => {
                if self.cursor != 0 {
                    self.cursor -= 1;
                    self.column = self.column_of(self.cursor);
                }
                NanoAction::Continue
            }
            keyboard::KeyEvent::Right => {
                if self.cursor < self.length {
                    self.cursor += 1;
                    self.column = self.column_of(self.cursor);
                }
                NanoAction::Continue
            }
            keyboard::KeyEvent::Up => {
                self.move_up();
                NanoAction::Continue
            }
            keyboard::KeyEvent::Down => {
                self.move_down();
                NanoAction::Continue
            }
            keyboard::KeyEvent::Home => {
                self.cursor = self.line_start(self.cursor);
                self.column = 0;
                NanoAction::Continue
            }
            keyboard::KeyEvent::End => {
                self.cursor = self.line_end(self.cursor);
                self.column = self.column_of(self.cursor);
                NanoAction::Continue
            }
            keyboard::KeyEvent::PageUp => {
                self.page_up(view_rows);
                NanoAction::Continue
            }
            keyboard::KeyEvent::PageDown => {
                self.page_down(view_rows);
                NanoAction::Continue
            }
            keyboard::KeyEvent::Delete => {
                self.remove_at();
                NanoAction::Continue
            }
            keyboard::KeyEvent::Escape => {
                self.exit_armed = false;
                NanoAction::Continue
            }
            keyboard::KeyEvent::Byte(_) => NanoAction::Continue,
        };
        if action == NanoAction::Continue {
            self.update_scroll(view_rows, width);
        }
        action
    }

    fn request_exit(&mut self) -> NanoAction {
        if self.modified && !self.exit_armed {
            self.exit_armed = true;
            self.set_message(
                b"[ Warning: buffer is modified; press Ctrl+X again to discard ]",
                true,
            );
            NanoAction::Continue
        } else {
            NanoAction::Exit
        }
    }

    fn insert(&mut self, byte: u8) {
        if self.length == NANO_BUFFER_SIZE {
            self.set_message(b"[ Error: editor memory is full ]", true);
            return;
        }
        self.last_was_cut = false;
        self.bytes
            .copy_within(self.cursor..self.length, self.cursor + 1);
        self.bytes[self.cursor] = byte;
        self.length += 1;
        self.cursor += 1;
        self.column = self.column_of(self.cursor);
        self.modified = true;
        self.exit_armed = false;
    }

    fn remove_before(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.last_was_cut = false;
        self.bytes
            .copy_within(self.cursor..self.length, self.cursor - 1);
        self.length -= 1;
        self.cursor -= 1;
        self.column = self.column_of(self.cursor);
        self.modified = true;
        self.exit_armed = false;
    }

    fn remove_at(&mut self) {
        if self.cursor == self.length {
            return;
        }
        self.last_was_cut = false;
        self.bytes
            .copy_within(self.cursor + 1..self.length, self.cursor);
        self.length -= 1;
        self.modified = true;
        self.exit_armed = false;
    }

    fn move_up(&mut self) {
        let start = self.line_start(self.cursor);
        if start == 0 {
            return;
        }
        let previous_end = start - 1;
        let previous_start = self.line_start(previous_end);
        self.cursor = (previous_start + self.column).min(previous_end);
    }

    fn move_down(&mut self) {
        let end = self.line_end(self.cursor);
        if end == self.length {
            return;
        }
        let next_start = end + 1;
        let next_end = self.line_end(next_start);
        self.cursor = (next_start + self.column).min(next_end);
    }

    fn page_up(&mut self, view_rows: usize) {
        let target = self
            .line_number(self.cursor)
            .saturating_sub(view_rows.max(1))
            .max(1);
        let start = self.line_start_of_index(target - 1);
        self.cursor = (start + self.column).min(self.line_end(start));
    }

    fn page_down(&mut self, view_rows: usize) {
        let target = (self.line_number(self.cursor) + view_rows.max(1)).min(self.line_count());
        let start = self.line_start_of_index(target - 1);
        self.cursor = (start + self.column).min(self.line_end(start));
    }

    fn cut_line(&mut self) {
        if self.length == 0 {
            self.set_message(b"[ Nothing to cut ]", false);
            return;
        }
        let start = self.line_start(self.cursor);
        let mut end = self.line_end(self.cursor);
        if end < self.length {
            end += 1;
        }
        let line_length = end - start;
        if self.last_was_cut && self.cut_length + line_length <= NANO_BUFFER_SIZE {
            self.cut[self.cut_length..self.cut_length + line_length]
                .copy_from_slice(&self.bytes[start..end]);
            self.cut_length += line_length;
        } else if !self.last_was_cut {
            self.cut[..line_length].copy_from_slice(&self.bytes[start..end]);
            self.cut_length = line_length;
        }
        self.last_was_cut = true;
        self.bytes.copy_within(end..self.length, start);
        self.length -= line_length;
        self.cursor = start.min(self.length);
        self.column = 0;
        self.modified = true;
        self.exit_armed = false;
        self.set_message(b"[ Cut 1 line ]", false);
    }

    fn paste(&mut self) {
        if self.cut_length == 0 {
            self.set_message(b"[ Cutbuffer is empty ]", false);
            return;
        }
        if self.length + self.cut_length > NANO_BUFFER_SIZE {
            self.set_message(b"[ Error: editor memory is full ]", true);
            return;
        }
        self.last_was_cut = false;
        self.bytes
            .copy_within(self.cursor..self.length, self.cursor + self.cut_length);
        self.bytes[self.cursor..self.cursor + self.cut_length]
            .copy_from_slice(&self.cut[..self.cut_length]);
        self.length += self.cut_length;
        self.cursor += self.cut_length;
        self.column = self.column_of(self.cursor);
        self.modified = true;
        self.exit_armed = false;
        self.set_message(b"[ Pasted cutbuffer ]", false);
    }

    pub fn search(&mut self, needle: &[u8]) {
        if needle.is_empty() {
            self.set_message(b"[ Search cancelled ]", false);
            return;
        }
        let mut start = self.cursor + 1;
        let mut wrapped = false;
        loop {
            if start + needle.len() > self.length || start > self.length {
                if wrapped {
                    self.set_message(b"[ Not found ]", true);
                    return;
                }
                wrapped = true;
                start = 0;
                continue;
            }
            if self.bytes[start..start + needle.len()] == *needle {
                self.cursor = start;
                self.column = self.column_of(self.cursor);
                let mut buffer = [0u8; MAX_MESSAGE_BYTES];
                let mut length = 0usize;
                push_bytes(&mut buffer, &mut length, b"[ Found on line ");
                push_number(&mut buffer, &mut length, self.line_number(start) as u64);
                push_bytes(
                    &mut buffer,
                    &mut length,
                    if wrapped {
                        b"; search wrapped ]".as_slice()
                    } else {
                        b" ]".as_slice()
                    },
                );
                self.set_message(&buffer[..length], false);
                return;
            }
            start += 1;
        }
    }

    fn line_start(&self, offset: usize) -> usize {
        self.bytes[..offset.min(self.length)]
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |position| position + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.bytes[..self.length]
            .iter()
            .skip(offset.min(self.length))
            .position(|&byte| byte == b'\n')
            .map_or(self.length, |position| offset + position)
    }

    fn line_count(&self) -> usize {
        self.bytes[..self.length]
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count()
            + usize::from(self.length == 0 || self.bytes[self.length - 1] != b'\n')
    }

    fn line_number(&self, offset: usize) -> usize {
        self.bytes[..offset.min(self.length)]
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count()
            + 1
    }

    fn column_of(&self, offset: usize) -> usize {
        offset - self.line_start(offset)
    }

    fn line_slice(&self, index: usize) -> &[u8] {
        let start = self.line_start_of_index(index);
        let end = self.line_end(start);
        &self.bytes[start..end]
    }

    fn line_start_of_index(&self, index: usize) -> usize {
        let mut offset = 0usize;
        for _ in 0..index {
            offset = self.line_end(offset);
            if offset == self.length {
                return self.length;
            }
            offset += 1;
        }
        offset
    }

    fn update_scroll(&mut self, view_rows: usize, width: usize) {
        let line = self.line_number(self.cursor) - 1;
        if line < self.top_line {
            self.top_line = line;
        } else if line >= self.top_line + view_rows.max(1) {
            self.top_line = line + 1 - view_rows.max(1);
        }
        if self.column < self.left_column {
            self.left_column = self.column;
        } else if self.column >= self.left_column + width.max(1) {
            self.left_column = self.column + 1 - width.max(1);
        }
    }

    fn set_message(&mut self, message: &[u8], error: bool) {
        let length = message.len().min(MAX_MESSAGE_BYTES);
        self.message[..length].copy_from_slice(&message[..length]);
        self.message_length = length;
        self.message_error = error;
    }

    fn file_name(&self) -> &[u8] {
        if self.name_length == 0 {
            b""
        } else {
            &self.name[..self.name_length]
        }
    }

    fn draw(&self, layout: console::InstallerLayout) {
        let view_rows = layout.rows.saturating_sub(3);
        let width = layout.columns;
        let total_lines = self.line_count();
        let (line, column) = (self.line_number(self.cursor), self.column_of(self.cursor));

        let mut bar = [0u8; 160];
        let mut bar_length = 0usize;
        push_bytes(&mut bar, &mut bar_length, b"File: ");
        let name = if self.name_length == 0 {
            NEW_BUFFER
        } else {
            &self.name[..self.name_length]
        };
        push_bytes(&mut bar, &mut bar_length, name);
        if self.modified {
            push_bytes(&mut bar, &mut bar_length, b" *");
        }
        let mut right = [0u8; 48];
        let mut right_length = 0usize;
        push_bytes(&mut right, &mut right_length, b"Line ");
        push_number(&mut right, &mut right_length, line as u64);
        push_bytes(&mut right, &mut right_length, b"/");
        push_number(&mut right, &mut right_length, total_lines as u64);
        push_bytes(&mut right, &mut right_length, b"  Col ");
        push_number(&mut right, &mut right_length, column as u64);
        draw_title_row(layout, 0, &bar[..bar_length], &right[..right_length]);

        for row in 0..view_rows {
            let index = self.top_line + row;
            if index >= total_lines {
                clear_row(layout, row + 1, 0, width);
                continue;
            }
            let slice = self.line_slice(index);
            let start = self.left_column.min(slice.len());
            let end = (self.left_column + width).min(slice.len());
            console::installer_text(
                layout,
                row + 1,
                0,
                &slice[start..end],
                console::InstallerStyle::Normal,
            );
            clear_row(layout, row + 1, end - start, width);
        }

        let cursor_line = line - 1;
        if cursor_line >= self.top_line && cursor_line < self.top_line + view_rows {
            let slice = self.line_slice(cursor_line);
            let character = if column >= self.left_column + width || column >= slice.len() {
                b" ".as_slice()
            } else {
                &slice[column..column + 1]
            };
            console::installer_text(
                layout,
                cursor_line - self.top_line + 1,
                column - self.left_column,
                character,
                console::InstallerStyle::Selected,
            );
        }

        draw_status_row(layout, view_rows + 1, self.message(), self.message_error);
        draw_shortcut_rows(layout, view_rows + 2, view_rows + 3);
    }
}

fn push_bytes(buffer: &mut [u8], length: &mut usize, bytes: &[u8]) {
    for &byte in bytes {
        if *length == buffer.len() {
            return;
        }
        buffer[*length] = byte;
        *length += 1;
    }
}

fn push_number(buffer: &mut [u8], length: &mut usize, value: u64) {
    let mut digits = [b'0'; 20];
    let mut count = 1usize;
    let mut remaining = value;
    while remaining > 0 {
        digits[20 - count] = b'0' + (remaining % 10) as u8;
        remaining /= 10;
        if remaining > 0 {
            count += 1;
        }
    }
    push_bytes(buffer, length, &digits[20 - count..]);
}

fn draw_title_row(layout: console::InstallerLayout, row: usize, left: &[u8], right: &[u8]) {
    let mut line = [b' '; 200];
    let line_length = layout.columns.min(line.len());
    let left_length = left.len().min(line_length);
    let right_length = right.len().min(line_length.saturating_sub(left_length));
    line[..left_length].copy_from_slice(&left[..left_length]);
    line[line_length - right_length..line_length].copy_from_slice(&right[..right_length]);
    console::installer_text(
        layout,
        row,
        0,
        &line[..line_length],
        console::InstallerStyle::Normal,
    );
}

fn clear_row(layout: console::InstallerLayout, row: usize, used: usize, width: usize) {
    if used >= width {
        return;
    }
    let padding = [b' '; 128];
    let count = (width - used).min(padding.len());
    console::installer_text(
        layout,
        row,
        used,
        &padding[..count],
        console::InstallerStyle::Normal,
    );
}

fn draw_status_row(layout: console::InstallerLayout, row: usize, message: &[u8], error: bool) {
    let style = if error {
        console::InstallerStyle::Error
    } else if message.is_empty() {
        console::InstallerStyle::Normal
    } else {
        console::InstallerStyle::Success
    };
    let mut line = [b' '; 200];
    let line_length = layout.columns.min(line.len());
    let message_length = message.len().min(line_length);
    line[..message_length].copy_from_slice(&message[..message_length]);
    console::installer_text(layout, row, 0, &line[..line_length], style);
}

fn draw_shortcut_rows(layout: console::InstallerLayout, first: usize, second: usize) {
    const ROW_ONE: [(&[u8], &[u8]); 5] = [
        (b"^G", b"Help"),
        (b"^O", b"Write Out"),
        (b"^W", b"Where Is"),
        (b"^K", b"Cut Line"),
        (b"^Y", b"Prev Page"),
    ];
    const ROW_TWO: [(&[u8], &[u8]); 5] = [
        (b"^X", b"Exit"),
        (b"^U", b"Paste"),
        (b"^C", b"Cur Pos"),
        (b"^D", b"Del Char"),
        (b"^V", b"Next Page"),
    ];
    draw_shortcut_row(layout, first, &ROW_ONE);
    draw_shortcut_row(layout, second, &ROW_TWO);
}

fn draw_shortcut_row(layout: console::InstallerLayout, row: usize, entries: &[(&[u8], &[u8])]) {
    let mut line = [b' '; 200];
    let mut length = 0usize;
    let limit = layout.columns.min(line.len());
    for (index, (key, label)) in entries.iter().enumerate() {
        if index != 0 && length + 2 <= limit {
            line[length] = b' ';
            line[length + 1] = b' ';
            length += 2;
        }
        for bytes in [*key, b" ".as_slice(), *label] {
            for &byte in bytes {
                if length == limit {
                    break;
                }
                line[length] = byte;
                length += 1;
            }
        }
    }
    console::installer_text(
        layout,
        row,
        0,
        &line[..length],
        console::InstallerStyle::Normal,
    );
    clear_row(layout, row, length, layout.columns);
}

struct NanoInput {
    con_in: *mut uefi::SimpleTextInputProtocol,
    keyboard: keyboard::Keyboard,
    serial: SerialInput,
}

impl NanoInput {
    fn new(con_in: *mut uefi::SimpleTextInputProtocol) -> Self {
        let mut keyboard = keyboard::Keyboard::new();
        if con_in.is_null() {
            keyboard.init();
        }
        Self {
            con_in,
            keyboard,
            serial: SerialInput::new(),
        }
    }

    fn poll(&mut self) -> Option<keyboard::KeyEvent> {
        let event = if self.con_in.is_null() {
            self.keyboard.poll_event()
        } else {
            self.keyboard.poll_event_uefi(self.con_in)
        };
        event.or_else(|| self.serial.poll())
    }

    fn wait(&mut self) -> keyboard::KeyEvent {
        loop {
            if let Some(event) = self.poll() {
                return event;
            }
            unsafe { x86_64::pause() };
        }
    }
}

fn prompt_line(
    input: &mut NanoInput,
    layout: console::InstallerLayout,
    row: usize,
    prompt: &[u8],
    initial: &[u8],
) -> Option<([u8; 128], usize)> {
    let mut buffer = [0u8; 128];
    let mut length = initial.len().min(buffer.len());
    buffer[..length].copy_from_slice(&initial[..length]);
    let mut cursor = length;
    loop {
        let mut line = [b' '; 128];
        let limit = layout.columns.min(line.len());
        let mut content = 0usize;
        push_bytes(&mut line, &mut content, prompt);
        if content < limit {
            let available = limit - content;
            let shown = length.min(available);
            line[content..content + shown].copy_from_slice(&buffer[..shown]);
        }
        console::installer_text(
            layout,
            row,
            0,
            &line[..limit],
            console::InstallerStyle::Normal,
        );
        let character = if cursor >= length {
            b" ".as_slice()
        } else {
            &buffer[cursor..cursor + 1]
        };
        console::installer_text(
            layout,
            row,
            prompt.len() + cursor,
            character,
            console::InstallerStyle::Selected,
        );
        match input.wait() {
            keyboard::KeyEvent::Byte(b'\r') | keyboard::KeyEvent::Byte(b'\n') => {
                return Some((buffer, length))
            }
            keyboard::KeyEvent::Byte(3) | keyboard::KeyEvent::Escape => return None,
            keyboard::KeyEvent::Byte(8) | keyboard::KeyEvent::Byte(127) => {
                if cursor != 0 {
                    buffer.copy_within(cursor..length, cursor - 1);
                    length -= 1;
                    cursor -= 1;
                }
            }
            keyboard::KeyEvent::Byte(byte @ 32..=126) => {
                if length == buffer.len() {
                    continue;
                }
                buffer.copy_within(cursor..length, cursor + 1);
                buffer[cursor] = byte;
                length += 1;
                cursor += 1;
            }
            keyboard::KeyEvent::Left => cursor = cursor.saturating_sub(1),
            keyboard::KeyEvent::Right => cursor = (cursor + 1).min(length),
            keyboard::KeyEvent::Home => cursor = 0,
            keyboard::KeyEvent::End => cursor = length,
            keyboard::KeyEvent::Delete if cursor < length => {
                buffer.copy_within(cursor + 1..length, cursor);
                length -= 1;
            }
            keyboard::KeyEvent::Delete => {}
            _ => {}
        }
    }
}

fn draw_help_screen(layout: console::InstallerLayout) {
    const LINES: [&[u8]; 9] = [
        b"nano keyboard commands",
        b"^X Exit (press twice when modified)    ^O Write Out (read-only VFS)",
        b"^W Where Is (search)                   ^G Help",
        b"^K Cut Line                            ^U Paste",
        b"^Y/^V or PgUp/PgDn Page Up/Down        ^C Cursor Position",
        b"^D or Del Delete Character             Arrows, Home, End move",
        b"Enter inserts a newline                Tab inserts 4 spaces",
        b"Backspace deletes backwards",
        b"",
    ];
    for (row, line) in LINES.iter().enumerate().take(layout.rows) {
        console::installer_text(
            layout,
            row,
            0,
            line,
            if row == 0 {
                console::InstallerStyle::Success
            } else {
                console::InstallerStyle::Normal
            },
        );
    }
}

pub fn run(con_in: *mut uefi::SimpleTextInputProtocol, name: &[u8], data: Option<&[u8]>) -> bool {
    let layout = console::installer_begin(NANO_TITLE);
    if !layout.visible || layout.rows < MIN_VIEW_ROWS + 3 {
        console::installer_end();
        console::write(b"nano: the editor needs a graphical console\r\n");
        return false;
    }
    let mut editor = NanoEditor::new(name);
    if let Some(data) = data {
        editor.load(data);
        let mut message = [0u8; MAX_MESSAGE_BYTES];
        let mut length = 0usize;
        push_bytes(&mut message, &mut length, b"[ Read ");
        push_number(&mut message, &mut length, editor.line_count() as u64);
        push_bytes(
            &mut message,
            &mut length,
            if editor.line_count() == 1 {
                b" line ]".as_slice()
            } else {
                b" lines ]".as_slice()
            },
        );
        editor.set_message(&message[..length], false);
    }
    let mut input = NanoInput::new(con_in);
    let view_rows = layout.rows - 3;
    editor.draw(layout);
    loop {
        let event = input.wait();
        if editor.handle_event(event, view_rows, layout.columns) == NanoAction::Exit {
            break;
        }
        match editor.request() {
            NanoRequest::None => {}
            NanoRequest::Help => {
                editor.clear_request();
                draw_help_screen(layout);
                let _ = input.wait();
            }
            NanoRequest::WriteOut => {
                editor.clear_request();
                let row = view_rows + 1;
                if prompt_line(
                    &mut input,
                    layout,
                    row,
                    b"File Name to Write: ",
                    editor.file_name(),
                )
                .is_some()
                {
                    editor.set_message(b"[ Error: the boot filesystem is read-only ]", true);
                } else {
                    editor.set_message(b"[ Write cancelled ]", false);
                }
            }
            NanoRequest::Search => {
                editor.clear_request();
                let row = view_rows + 1;
                let answer = prompt_line(&mut input, layout, row, b"Search: ", b"");
                if let Some((buffer, length)) = answer {
                    editor.search(&buffer[..length]);
                } else {
                    editor.search(b"");
                }
            }
        }
        editor.draw(layout);
    }
    console::installer_end();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_text(editor: &mut NanoEditor, text: &[u8]) {
        for &byte in text {
            assert_eq!(
                editor.handle_event(keyboard::KeyEvent::Byte(byte), 20, 80),
                NanoAction::Continue
            );
        }
    }

    #[test]
    fn loading_normalizes_crlf_and_reports_lines() {
        let mut editor = NanoEditor::new(b"/etc/os-release");
        assert!(editor.load(b"NAME=LibraryOS\r\nVERSION=1\r\n"));
        assert_eq!(editor.bytes(), b"NAME=LibraryOS\nVERSION=1\n");
        assert!(!editor.modified());
        assert_eq!(editor.cursor_position(), (1, 0));
    }

    #[test]
    fn typing_moving_and_editing_update_the_buffer() {
        let mut editor = NanoEditor::new(b"");
        type_text(&mut editor, b"alpha");
        assert_eq!(editor.bytes(), b"alpha");
        assert!(editor.modified());
        editor.handle_event(keyboard::KeyEvent::Home, 20, 80);
        editor.handle_event(keyboard::KeyEvent::Right, 20, 80);
        editor.handle_event(keyboard::KeyEvent::Byte(8), 20, 80);
        assert_eq!(editor.bytes(), b"lpha");
        editor.handle_event(keyboard::KeyEvent::End, 20, 80);
        type_text(&mut editor, b" beta");
        assert_eq!(editor.bytes(), b"lpha beta");
        editor.handle_event(keyboard::KeyEvent::Left, 20, 80);
        editor.handle_event(keyboard::KeyEvent::Delete, 20, 80);
        assert_eq!(editor.bytes(), b"lpha bet");
    }

    #[test]
    fn enter_splits_lines_and_backspace_joins_them() {
        let mut editor = NanoEditor::new(b"");
        type_text(&mut editor, b"one");
        editor.handle_event(keyboard::KeyEvent::End, 20, 80);
        editor.handle_event(keyboard::KeyEvent::Byte(b'\r'), 20, 80);
        type_text(&mut editor, b"two");
        assert_eq!(editor.bytes(), b"one\ntwo");
        assert_eq!(editor.cursor_position(), (2, 3));
        for _ in 0..4 {
            editor.handle_event(keyboard::KeyEvent::Byte(8), 20, 80);
        }
        assert_eq!(editor.bytes(), b"one");
        assert_eq!(editor.cursor_position(), (1, 3));
    }

    #[test]
    fn tab_inserts_spaces() {
        let mut editor = NanoEditor::new(b"");
        editor.handle_event(keyboard::KeyEvent::Byte(b'\t'), 20, 80);
        assert_eq!(editor.bytes(), b"    ");
    }

    #[test]
    fn cut_and_paste_move_whole_lines() {
        let mut editor = NanoEditor::new(b"");
        assert!(editor.load(b"one\ntwo\n"));
        editor.handle_event(keyboard::KeyEvent::Byte(0x0b), 20, 80);
        assert_eq!(editor.bytes(), b"two\n");
        editor.handle_event(keyboard::KeyEvent::Byte(0x0b), 20, 80);
        assert_eq!(editor.bytes(), b"");
        editor.handle_event(keyboard::KeyEvent::Byte(0x15), 20, 80);
        assert_eq!(editor.bytes(), b"one\ntwo\n");
        editor.handle_event(keyboard::KeyEvent::Byte(0x15), 20, 80);
        assert_eq!(editor.bytes(), b"one\ntwo\none\ntwo\n");
        editor.handle_event(keyboard::KeyEvent::Byte(0x03), 20, 80);
        assert!(editor.message().starts_with(b"Line "));
    }

    #[test]
    fn search_finds_and_wraps_around_the_cursor() {
        let mut editor = NanoEditor::new(b"");
        assert!(editor.load(b"alpha beta\nbeta again\n"));
        editor.search(b"beta");
        assert_eq!(editor.cursor_position(), (1, 6));
        editor.search(b"beta");
        assert_eq!(editor.cursor_position(), (2, 0));
        editor.search(b"beta");
        assert!(editor.message().starts_with(b"[ Found on line 1"));
        editor.search(b"absent");
        assert!(editor.message().starts_with(b"[ Not found"));
        editor.search(b"");
        assert!(editor.message().starts_with(b"[ Search cancelled"));
    }

    #[test]
    fn paging_moves_by_the_viewport() {
        let mut editor = NanoEditor::new(b"");
        let mut source = [0u8; 256];
        let mut length = 0usize;
        for index in 0..30u64 {
            push_number(&mut source, &mut length, index + 1);
            push_bytes(&mut source, &mut length, b"\n");
        }
        assert!(editor.load(&source[..length]));
        editor.handle_event(keyboard::KeyEvent::PageDown, 6, 80);
        assert_eq!(editor.cursor_position(), (7, 0));
        editor.handle_event(keyboard::KeyEvent::PageDown, 6, 80);
        assert_eq!(editor.cursor_position(), (13, 0));
        editor.handle_event(keyboard::KeyEvent::Byte(0x19), 6, 80);
        assert_eq!(editor.cursor_position(), (7, 0));
        editor.handle_event(keyboard::KeyEvent::PageUp, 6, 80);
        assert_eq!(editor.cursor_position(), (1, 0));
    }

    #[test]
    fn exit_is_armed_while_the_buffer_is_modified() {
        let mut editor = NanoEditor::new(b"");
        assert_eq!(
            editor.handle_event(keyboard::KeyEvent::Byte(0x18), 20, 80),
            NanoAction::Exit
        );
        type_text(&mut editor, b"draft");
        assert_eq!(
            editor.handle_event(keyboard::KeyEvent::Byte(0x18), 20, 80),
            NanoAction::Continue
        );
        assert!(editor
            .message()
            .starts_with(b"[ Warning: buffer is modified"));
        assert_eq!(
            editor.handle_event(keyboard::KeyEvent::Byte(0x18), 20, 80),
            NanoAction::Exit
        );
    }

    #[test]
    fn control_keys_request_help_write_out_and_search() {
        let mut editor = NanoEditor::new(b"");
        assert!(editor.load(b"one\ntwo\n"));
        editor.handle_event(keyboard::KeyEvent::Byte(0x03), 20, 80);
        assert_eq!(editor.message(), b"Line 1/2  Col 0".as_slice());
        editor.handle_event(keyboard::KeyEvent::Byte(0x17), 20, 80);
        assert_eq!(editor.request(), NanoRequest::Search);
        editor.clear_request();
        editor.handle_event(keyboard::KeyEvent::Byte(0x0f), 20, 80);
        assert_eq!(editor.request(), NanoRequest::WriteOut);
        editor.clear_request();
        editor.handle_event(keyboard::KeyEvent::Byte(0x07), 20, 80);
        assert_eq!(editor.request(), NanoRequest::Help);
    }

    #[test]
    fn cursor_position_tracks_movement_across_lines() {
        let mut editor = NanoEditor::new(b"");
        assert!(editor.load(b"alpha\nbeta gamma\n"));
        editor.handle_event(keyboard::KeyEvent::End, 20, 80);
        assert_eq!(editor.cursor_position(), (1, 5));
        editor.handle_event(keyboard::KeyEvent::Down, 20, 80);
        assert_eq!(editor.cursor_position(), (2, 5));
        editor.handle_event(keyboard::KeyEvent::End, 20, 80);
        assert_eq!(editor.cursor_position(), (2, 10));
        editor.handle_event(keyboard::KeyEvent::Up, 20, 80);
        assert_eq!(editor.cursor_position(), (1, 5));
    }
}
