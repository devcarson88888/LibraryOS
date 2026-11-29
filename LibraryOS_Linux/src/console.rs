use crate::arch::x86_64;
use crate::font::{FONT_ATLAS, GLYPH_HEIGHT, GLYPH_WIDTH};
use crate::uefi::{
    BootServices, GraphicsOutputModeInfo, GraphicsOutputProtocol, SimpleTextOutputProtocol,
    EFI_SUCCESS, GRAPHICS_OUTPUT_PROTOCOL_GUID,
};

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
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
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

pub fn panic_write(bytes: &[u8]) {
    serial_write(bytes);
}

pub struct FramebufferConsole {
    base: *mut u8,
    width: usize,
    height: usize,
    stride: usize,
    background_color: u32,
    color_shades: [u32; 256],
    cursor_x: usize,
    cursor_y: usize,
    columns: usize,
    rows: usize,
}

fn encode_color(pixel_format: u32, red: u8, green: u8, blue: u8) -> u32 {
    if pixel_format == 0 {
        (blue as u32) | ((green as u32) << 8) | ((red as u32) << 16)
    } else {
        (red as u32) | ((green as u32) << 8) | ((blue as u32) << 16)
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
        let background_color = encode_color(info.pixel_format, 0x0b, 0x10, 0x20);
        let foreground_color = encode_color(info.pixel_format, 0xe6, 0xed, 0xf3);
        let mut color_shades = [0; 256];
        for (alpha, shade) in color_shades.iter_mut().enumerate() {
            *shade = blend_color(background_color, foreground_color, alpha as u8);
        }
        Some(Self {
            base: info.base as *mut u8,
            width,
            height,
            stride,
            background_color,
            color_shades,
            cursor_x: 0,
            cursor_y: 0,
            columns: width / Self::CHAR_WIDTH,
            rows: height / Self::CHAR_HEIGHT,
        })
    }

    pub fn clear(&mut self) {
        self.fill_rectangle(0, 0, self.width, self.height, self.background_color);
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
            row * Self::CHAR_HEIGHT,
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
        let start_y = row * Self::CHAR_HEIGHT + Self::VERTICAL_PADDING;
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
        let row_height = self.height / self.rows;
        let row_pixels = row_height * self.stride;
        let framebuffer_pixels = self.height * self.stride;
        let copy_pixels = (self.height - row_height) * self.stride;
        unsafe {
            let framebuffer = self.base.cast::<u32>();
            for offset in 0..copy_pixels {
                framebuffer
                    .add(offset)
                    .write_volatile(framebuffer.add(row_pixels + offset).read_volatile());
            }
            for offset in copy_pixels..framebuffer_pixels {
                framebuffer
                    .add(offset)
                    .write_volatile(self.background_color);
            }
        }
        self.cursor_y = self.rows - 1;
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

unsafe fn serial_write_byte(byte: u8) {
    for _ in 0..100_000 {
        if x86_64::inb(0x3f8 + 5) & 0x20 != 0 {
            x86_64::outb(0x3f8, byte);
            return;
        }
        x86_64::pause();
    }
}
