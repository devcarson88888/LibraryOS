use crate::arch::x86_64;
use crate::font::{FONT_ATLAS, GLYPH_HEIGHT, GLYPH_WIDTH};
use crate::uefi::{
    BootServices, GraphicsOutputModeInfo, GraphicsOutputProtocol, SimpleTextOutputProtocol,
    EFI_SUCCESS, GRAPHICS_OUTPUT_PROTOCOL_GUID,
};
use crate::version;

pub struct UefiConsole {
    output: *mut SimpleTextOutputProtocol,
}

impl UefiConsole {
    pub unsafe fn new(output: *mut SimpleTextOutputProtocol) -> Self {
        Self { output }
    }

    pub unsafe fn print(&self, bytes: &[u8]) {
        serial_write(bytes);
        write_uefi_output(self.output, bytes);
    }
}

unsafe fn write_uefi_output(output: *mut SimpleTextOutputProtocol, bytes: &[u8]) {
    if output.is_null() {
        return;
    }
    let mut buffer = [0u16; 128];
    for chunk in bytes.chunks(63) {
        let mut length = 0;
        for &byte in chunk {
            if byte == b'\n' {
                buffer[length] = b'\r' as u16;
                length += 1;
            }
            buffer[length] = byte as u16;
            length += 1;
        }
        buffer[length] = 0;
        let _ = ((*output).output_string)(output, buffer.as_ptr());
    }
}

#[derive(Clone, Copy)]
pub struct FramebufferInfo {
    pub base: u64,
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixel_format: u32,
}

pub unsafe fn locate_framebuffer(boot_services: &mut BootServices) -> Option<FramebufferInfo> {
    let mut protocol: *mut core::ffi::c_void = core::ptr::null_mut();
    let status = (boot_services.locate_protocol())(
        &GRAPHICS_OUTPUT_PROTOCOL_GUID,
        core::ptr::null_mut(),
        &mut protocol,
    );
    if status != EFI_SUCCESS || protocol.is_null() {
        return None;
    }
    let gop = &*(protocol as *const GraphicsOutputProtocol);
    if gop.mode.is_null() || (*gop.mode).info.is_null() {
        return None;
    }
    let mode = &*gop.mode;
    let info: GraphicsOutputModeInfo = *mode.info;
    if info.pixel_format > 1 || info.horizontal_resolution == 0 || info.vertical_resolution == 0 {
        return None;
    }
    Some(FramebufferInfo {
        base: mode.frame_buffer_base as u64,
        size: mode.frame_buffer_size,
        width: info.horizontal_resolution,
        height: info.vertical_resolution,
        stride: info.pixels_per_scan_line,
        pixel_format: info.pixel_format,
    })
}

static mut ACTIVE_CONSOLE: Option<FramebufferConsole> = None;
static mut UEFI_OUTPUT: *mut SimpleTextOutputProtocol = core::ptr::null_mut();
static mut INSTALLER_ACTIVE: bool = false;

pub unsafe fn install(console: FramebufferConsole) {
    ACTIVE_CONSOLE = Some(console);
}

pub unsafe fn install_uefi_output(output: *mut SimpleTextOutputProtocol) {
    UEFI_OUTPUT = output;
}

pub unsafe fn clear_uefi_output() {
    UEFI_OUTPUT = core::ptr::null_mut();
}

pub fn write(bytes: &[u8]) {
    serial_write(bytes);
    unsafe {
        if INSTALLER_ACTIVE {
            if core::ptr::addr_of_mut!(ACTIVE_CONSOLE).as_mut().is_none() {
                write_uefi_output(UEFI_OUTPUT, bytes);
            }
        } else if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.write(bytes);
        } else {
            write_uefi_output(UEFI_OUTPUT, bytes);
        }
    }
}

pub fn clear() {
    serial_write(b"\x1b[2J\x1b[H");
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.clear();
        } else if !UEFI_OUTPUT.is_null() {
            let _ = ((*UEFI_OUTPUT).clear_screen)(UEFI_OUTPUT);
        }
    }
}

pub fn write_number(mut value: u64) {
    let mut buffer = [0u8; 20];
    let mut index = buffer.len();
    loop {
        index -= 1;
        buffer[index] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    write(&buffer[index..]);
}

#[derive(Clone, Copy)]
pub struct InstallerLayout {
    pub left: usize,
    pub top: usize,
    pub columns: usize,
    pub rows: usize,
    pub cell_width: usize,
    pub cell_height: usize,
    pub visible: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InstallerStyle {
    Normal,
    Dim,
    Selected,
    Warning,
    Error,
    Success,
}

pub struct InstallerWriter {
    layout: InstallerLayout,
    row: usize,
    column: usize,
    style: InstallerStyle,
}

impl InstallerWriter {
    pub fn new(layout: InstallerLayout, row: usize, column: usize, style: InstallerStyle) -> Self {
        Self {
            layout,
            row,
            column,
            style,
        }
    }

    pub fn style(&mut self, style: InstallerStyle) {
        self.style = style;
    }

    pub fn text(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match byte {
                b'\n' => {
                    self.row += 1;
                    self.column = 0;
                }
                b'\r' => self.column = 0,
                b'\t' => self.column = (self.column + 4) & !3,
                _ => {
                    installer_text(self.layout, self.row, self.column, &[byte], self.style);
                    self.column += 1;
                }
            }
        }
    }

    pub fn number(&mut self, mut value: u64) {
        let mut buffer = [0u8; 20];
        let mut index = buffer.len();
        loop {
            index -= 1;
            buffer[index] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        self.text(&buffer[index..]);
    }
}

pub fn installer_begin(title: &[u8]) -> InstallerLayout {
    unsafe {
        INSTALLER_ACTIVE = true;
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.begin_installer(title)
        } else {
            if !UEFI_OUTPUT.is_null() {
                let _ = ((*UEFI_OUTPUT).clear_screen)(UEFI_OUTPUT);
            }
            write_uefi_output(UEFI_OUTPUT, title);
            write_uefi_output(UEFI_OUTPUT, b"\r\n");
            InstallerLayout {
                left: 0,
                top: 0,
                columns: 80,
                rows: 25,
                cell_width: 0,
                cell_height: 0,
                visible: false,
            }
        }
    }
}

pub fn installer_clear(layout: InstallerLayout) {
    if !layout.visible {
        return;
    }
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.clear_installer(layout);
        }
    }
}

pub fn installer_highlight(layout: InstallerLayout, row: usize, columns: usize) {
    if !layout.visible {
        return;
    }
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.installer_highlight(layout, row, columns);
        }
    }
}

pub fn installer_text(
    layout: InstallerLayout,
    row: usize,
    column: usize,
    bytes: &[u8],
    style: InstallerStyle,
) {
    if !layout.visible {
        return;
    }
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.installer_text(layout, row, column, bytes, style);
        }
    }
}

pub fn installer_input(
    layout: InstallerLayout,
    row: usize,
    column: usize,
    bytes: &[u8],
    columns: usize,
) {
    if !layout.visible {
        return;
    }
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.installer_input(layout, row, column, bytes, columns);
        }
    }
}

pub fn installer_footer(layout: InstallerLayout, left: &[u8], right: &[u8]) {
    if !layout.visible {
        return;
    }
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.installer_footer(layout, left, right);
        }
    }
}

pub fn installer_end() {
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.end_installer();
        }
        INSTALLER_ACTIVE = false;
    }
}

pub fn panic_write(bytes: &[u8]) {
    serial_write(bytes);
}

pub struct FramebufferConsole {
    base: *mut u8,
    width: usize,
    height: usize,
    stride: usize,
    pixel_format: u32,
    background_color: u32,
    color_shades: [u32; 256],
    shell_background_color: u32,
    shell_color_shades: [u32; 256],
    header_height: usize,
    content_top: usize,
    content_height: usize,
    cursor_x: usize,
    cursor_y: usize,
    columns: usize,
    rows: usize,
}

fn encode_color(pixel_format: u32, red: u8, green: u8, blue: u8) -> u32 {
    if pixel_format == 0 {
        (red as u32) | ((green as u32) << 8) | ((blue as u32) << 16)
    } else {
        (blue as u32) | ((green as u32) << 8) | ((red as u32) << 16)
    }
}

fn blend_channel(background: u8, foreground: u8, alpha: u8) -> u8 {
    let alpha = alpha as u16;
    ((background as u16 * (255 - alpha) + foreground as u16 * alpha + 127) / 255) as u8
}

fn blend_color(background: u32, foreground: u32, alpha: u8) -> u32 {
    let low = blend_channel(background as u8, foreground as u8, alpha) as u32;
    let middle = blend_channel((background >> 8) as u8, (foreground >> 8) as u8, alpha) as u32;
    let high = blend_channel((background >> 16) as u8, (foreground >> 16) as u8, alpha) as u32;
    low | (middle << 8) | (high << 16)
}

impl FramebufferConsole {
    const HORIZONTAL_PADDING: usize = 1;
    const VERTICAL_PADDING: usize = 2;
    const CHAR_WIDTH: usize = GLYPH_WIDTH + Self::HORIZONTAL_PADDING * 2;
    const CHAR_HEIGHT: usize = GLYPH_HEIGHT + Self::VERTICAL_PADDING * 2;

    pub fn new(info: FramebufferInfo) -> Option<Self> {
        let width = info.width as usize;
        let height = info.height as usize;
        let stride = info.stride as usize;
        if width < Self::CHAR_WIDTH || height < Self::CHAR_HEIGHT || stride < width {
            return None;
        }
        let required = height.checked_mul(stride)?.checked_mul(4)?;
        let end = (info.base as usize).checked_add(required)?;
        if info.base > u32::MAX as u64 || end > u32::MAX as usize || required > info.size {
            return None;
        }
        let header_height = if height >= Self::CHAR_HEIGHT * 3 {
            Self::CHAR_HEIGHT * 2
        } else {
            0
        };
        let content_top = header_height;
        let rows = ((height - content_top) / Self::CHAR_HEIGHT).max(1);
        let content_height = rows * Self::CHAR_HEIGHT;
        let background_color = encode_color(info.pixel_format, 0x05, 0x05, 0x05);
        let foreground_color = encode_color(info.pixel_format, 0xf2, 0xf2, 0xf2);
        let mut color_shades = [0; 256];
        for (alpha, shade) in color_shades.iter_mut().enumerate() {
            *shade = blend_color(background_color, foreground_color, alpha as u8);
        }
        Some(Self {
            base: info.base as *mut u8,
            width,
            height,
            stride,
            pixel_format: info.pixel_format,
            background_color,
            color_shades,
            shell_background_color: background_color,
            shell_color_shades: color_shades,
            header_height,
            content_top,
            content_height,
            cursor_x: 0,
            cursor_y: 0,
            columns: width / Self::CHAR_WIDTH,
            rows,
        })
    }

    pub fn clear(&mut self) {
        self.background_color = self.shell_background_color;
        self.color_shades = self.shell_color_shades;
        self.fill_rectangle(0, 0, self.width, self.height, self.background_color);
        if self.header_height != 0 {
            let orange = encode_color(self.pixel_format, 0xe9, 0x54, 0x20);
            let black = encode_color(self.pixel_format, 0, 0, 0);
            self.fill_rectangle(0, 0, self.width, self.header_height, orange);
            let margin = (self.width / 48).clamp(16, 64);
            let title_y = (self.header_height.saturating_sub(GLYPH_HEIGHT)) / 2;
            self.draw_installer_bytes(version::TITLE, margin, title_y, orange, black);
            let help = b"[ Help ]";
            let help_x = self
                .width
                .saturating_sub(margin + help.len() * Self::CHAR_WIDTH);
            self.draw_installer_bytes(help, help_x, title_y, orange, black);
        }
        self.cursor_x = 0;
        self.cursor_y = 0;
    }

    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match byte {
                b'\n' => {
                    self.cursor_x = 0;
                    self.cursor_y += 1;
                }
                b'\r' => self.cursor_x = 0,
                b'\t' => self.cursor_x = (self.cursor_x + 4) & !3,
                8 => {
                    if self.cursor_x > 0 {
                        self.cursor_x -= 1;
                        self.clear_cell(self.cursor_x, self.cursor_y);
                    }
                }
                _ => {
                    if self.cursor_x >= self.columns {
                        self.cursor_x = 0;
                        self.cursor_y += 1;
                    }
                    self.draw_glyph(self.cursor_x, self.cursor_y, byte);
                    self.cursor_x += 1;
                }
            }
            if self.cursor_y >= self.rows {
                self.scroll();
            }
        }
    }

    fn begin_installer(&mut self, title: &[u8]) -> InstallerLayout {
        let black = encode_color(self.pixel_format, 0, 0, 0);
        let white = encode_color(self.pixel_format, 0xee, 0xee, 0xee);
        self.background_color = black;
        for (alpha, shade) in self.color_shades.iter_mut().enumerate() {
            *shade = blend_color(black, white, alpha as u8);
        }
        self.fill_rectangle(0, 0, self.width, self.height, black);

        let bar_height = (Self::CHAR_HEIGHT * 2).min(self.height);
        let orange = encode_color(self.pixel_format, 0xe9, 0x54, 0x20);
        self.fill_rectangle(0, 0, self.width, bar_height, orange);
        let margin = (self.width / 48).clamp(16, 64);
        let title_y = (bar_height.saturating_sub(GLYPH_HEIGHT)) / 2;
        self.draw_installer_bytes(
            title,
            margin,
            title_y,
            orange,
            encode_color(self.pixel_format, 0, 0, 0),
        );
        let help = b"[ Help ]";
        let help_x = self
            .width
            .saturating_sub(margin + help.len() * Self::CHAR_WIDTH);
        self.draw_installer_bytes(
            help,
            help_x,
            title_y,
            orange,
            encode_color(self.pixel_format, 0, 0, 0),
        );

        let top = bar_height
            .saturating_add(Self::CHAR_HEIGHT)
            .min(self.height);
        let bottom = (Self::CHAR_HEIGHT * 2).min(self.height.saturating_sub(top));
        let columns = self.width.saturating_sub(margin * 2) / Self::CHAR_WIDTH;
        let rows = self.height.saturating_sub(top + bottom) / Self::CHAR_HEIGHT;
        self.cursor_x = 0;
        self.cursor_y = 0;
        InstallerLayout {
            left: margin,
            top,
            columns: columns.max(1),
            rows: rows.max(1),
            cell_width: Self::CHAR_WIDTH,
            cell_height: Self::CHAR_HEIGHT,
            visible: true,
        }
    }

    fn end_installer(&mut self) {
        self.background_color = self.shell_background_color;
        self.color_shades = self.shell_color_shades;
        self.clear();
    }

    fn clear_installer(&mut self, layout: InstallerLayout) {
        self.fill_rectangle(
            0,
            layout.top,
            self.width,
            self.height - layout.top,
            self.background_color,
        );
    }

    fn installer_highlight(&self, layout: InstallerLayout, row: usize, columns: usize) {
        if row >= layout.rows || columns == 0 {
            return;
        }
        let x = layout.left;
        let y = layout.top + row * layout.cell_height;
        let width = columns.min(layout.columns) * layout.cell_width;
        let background = encode_color(self.pixel_format, 0x24, 0x2a, 0x30);
        self.fill_rectangle(x, y, width, layout.cell_height, background);
        self.fill_rectangle(
            x,
            y,
            4.min(layout.cell_width),
            layout.cell_height,
            encode_color(self.pixel_format, 0xe9, 0x54, 0x20),
        );
    }

    fn installer_text(
        &self,
        layout: InstallerLayout,
        row: usize,
        column: usize,
        bytes: &[u8],
        style: InstallerStyle,
    ) {
        if row >= layout.rows || column >= layout.columns {
            return;
        }
        let x = layout.left + column * layout.cell_width;
        let y = layout.top + row * layout.cell_height;
        self.draw_installer_bytes(
            bytes,
            x,
            y,
            self.background_color,
            self.installer_foreground(style),
        );
    }

    fn installer_input(
        &self,
        layout: InstallerLayout,
        row: usize,
        column: usize,
        bytes: &[u8],
        columns: usize,
    ) {
        if row >= layout.rows || column >= layout.columns || columns == 0 {
            return;
        }
        let width = columns.min(layout.columns - column) * layout.cell_width;
        let x = layout.left + column * layout.cell_width;
        let y = layout.top + row * layout.cell_height;
        let background = encode_color(self.pixel_format, 0x10, 0x10, 0x10);
        self.fill_rectangle(x, y, width, layout.cell_height, background);
        let foreground = self.installer_foreground(InstallerStyle::Normal);
        self.draw_installer_bytes(bytes, x, y, background, foreground);
        if bytes.len() < width / layout.cell_width {
            self.draw_installer_bytes(
                b"_",
                x + bytes.len() * layout.cell_width,
                y,
                background,
                foreground,
            );
        }
    }

    fn installer_footer(&self, layout: InstallerLayout, left: &[u8], right: &[u8]) {
        if layout.rows == 0 {
            return;
        }
        let row = layout.rows - 1;
        let y = layout.top + row * layout.cell_height;
        self.fill_rectangle(
            layout.left,
            y,
            layout.columns * layout.cell_width,
            1,
            encode_color(self.pixel_format, 0x44, 0x44, 0x44),
        );
        self.installer_text(layout, row, 1, left, InstallerStyle::Dim);
        let right_column = layout.columns.saturating_sub(right.len() + 1);
        self.installer_text(layout, row, right_column, right, InstallerStyle::Normal);
    }

    fn installer_foreground(&self, style: InstallerStyle) -> u32 {
        let (red, green, blue) = match style {
            InstallerStyle::Normal => (0xee, 0xee, 0xee),
            InstallerStyle::Dim => (0xa8, 0xa8, 0xa8),
            InstallerStyle::Selected => (0xff, 0xff, 0xff),
            InstallerStyle::Warning => (0xf5, 0xb0, 0x66),
            InstallerStyle::Error => (0xff, 0x70, 0x70),
            InstallerStyle::Success => (0x69, 0xdb, 0x94),
        };
        encode_color(self.pixel_format, red, green, blue)
    }

    fn draw_installer_bytes(
        &self,
        bytes: &[u8],
        start_x: usize,
        start_y: usize,
        background: u32,
        foreground: u32,
    ) {
        for (index, &byte) in bytes.iter().enumerate() {
            if !(32..=126).contains(&byte) {
                continue;
            }
            let x = start_x + index * Self::CHAR_WIDTH + Self::HORIZONTAL_PADDING;
            let y = start_y + Self::VERTICAL_PADDING;
            if x >= self.width || y >= self.height {
                continue;
            }
            let glyph = &FONT_ATLAS[(byte - 32) as usize];
            unsafe {
                for font_y in 0..GLYPH_HEIGHT {
                    if y + font_y >= self.height {
                        break;
                    }
                    let mut pixel = self
                        .base
                        .add(((y + font_y) * self.stride + x) * 4)
                        .cast::<u32>();
                    for font_x in 0..GLYPH_WIDTH {
                        if x + font_x >= self.width {
                            break;
                        }
                        let alpha = glyph[font_y * GLYPH_WIDTH + font_x];
                        pixel.write_volatile(blend_color(background, foreground, alpha));
                        pixel = pixel.add(1);
                    }
                }
            }
        }
    }

    fn fill_rectangle(&self, x: usize, y: usize, width: usize, height: usize, color: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let right = (x + width).min(self.width);
        let bottom = (y + height).min(self.height);
        unsafe {
            for row in y..bottom {
                let mut pixel = self.base.add((row * self.stride + x) * 4).cast::<u32>();
                for _ in x..right {
                    pixel.write_volatile(color);
                    pixel = pixel.add(1);
                }
            }
        }
    }

    fn clear_cell(&mut self, column: usize, row: usize) {
        self.fill_rectangle(
            column * Self::CHAR_WIDTH,
            self.content_top + row * Self::CHAR_HEIGHT,
            Self::CHAR_WIDTH,
            Self::CHAR_HEIGHT,
            self.background_color,
        );
    }

    fn draw_glyph(&self, column: usize, row: usize, byte: u8) {
        let glyph = if (32..=126).contains(&byte) {
            &FONT_ATLAS[(byte - 32) as usize]
        } else {
            &FONT_ATLAS[0]
        };
        let start_x = column * Self::CHAR_WIDTH + Self::HORIZONTAL_PADDING;
        let start_y = self.content_top + row * Self::CHAR_HEIGHT + Self::VERTICAL_PADDING;
        unsafe {
            for font_y in 0..GLYPH_HEIGHT {
                let mut pixel = self
                    .base
                    .add(((start_y + font_y) * self.stride + start_x) * 4)
                    .cast::<u32>();
                for font_x in 0..GLYPH_WIDTH {
                    let alpha = glyph[font_y * GLYPH_WIDTH + font_x];
                    pixel.write_volatile(self.color_shades[alpha as usize]);
                    pixel = pixel.add(1);
                }
            }
        }
    }

    fn scroll(&mut self) {
        let row_height = Self::CHAR_HEIGHT;
        let row_pixels = row_height * self.stride;
        let content_pixels = self.content_height * self.stride;
        let copy_pixels = content_pixels.saturating_sub(row_pixels);
        unsafe {
            let framebuffer = self.base.cast::<u32>();
            let content_start = self.content_top * self.stride;
            for offset in 0..copy_pixels {
                framebuffer.add(content_start + offset).write_volatile(
                    framebuffer
                        .add(content_start + row_pixels + offset)
                        .read_volatile(),
                );
            }
            for offset in copy_pixels..content_pixels {
                framebuffer
                    .add(content_start + offset)
                    .write_volatile(self.background_color);
            }
        }
        self.cursor_y = self.rows.saturating_sub(1);
    }
}

pub unsafe fn serial_init() {
    x86_64::outb(0x3f8 + 1, 0x00);
    x86_64::outb(0x3f8 + 3, 0x80);
    x86_64::outb(0x3f8, 0x01);
    x86_64::outb(0x3f8 + 1, 0x00);
    x86_64::outb(0x3f8 + 3, 0x03);
    x86_64::outb(0x3f8 + 2, 0xc7);
    x86_64::outb(0x3f8 + 4, 0x0b);
}

pub fn serial_write(bytes: &[u8]) {
    for &byte in bytes {
        unsafe { serial_write_byte(byte) };
    }
}

pub fn serial_read_byte() -> Option<u8> {
    unsafe {
        if x86_64::inb(0x3f8 + 5) & 0x01 == 0 {
            None
        } else {
            Some(x86_64::inb(0x3f8))
        }
    }
}

pub fn serial_pending() -> bool {
    unsafe { x86_64::inb(0x3f8 + 5) & 0x01 != 0 }
}

unsafe fn serial_write_byte(byte: u8) {
    for _ in 0..100_000 {
        if x86_64::inb(0x3f8 + 5) & 0x20 != 0 {
            x86_64::outb(0x3f8, byte);
            return;
        }
        x86_64::pause();
    }
}
