use crate::arch::x86_64;
use crate::uefi::{
    BootServices, GraphicsOutputModeInfo, GraphicsOutputProtocol, SimpleTextOutputProtocol,
    EFI_SUCCESS, GRAPHICS_OUTPUT_PROTOCOL_GUID,
};

const FONT_5X7: [[u8; 5]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00],
    [0x00, 0x00, 0x5f, 0x00, 0x00],
    [0x00, 0x07, 0x00, 0x07, 0x00],
    [0x14, 0x7f, 0x14, 0x7f, 0x14],
    [0x24, 0x2a, 0x7f, 0x2a, 0x12],
    [0x23, 0x13, 0x08, 0x64, 0x62],
    [0x36, 0x49, 0x55, 0x22, 0x50],
    [0x00, 0x05, 0x03, 0x00, 0x00],
    [0x00, 0x1c, 0x22, 0x41, 0x00],
    [0x00, 0x41, 0x22, 0x1c, 0x00],
    [0x14, 0x08, 0x3e, 0x08, 0x14],
    [0x08, 0x08, 0x3e, 0x08, 0x08],
    [0x00, 0x50, 0x30, 0x00, 0x00],
    [0x08, 0x08, 0x08, 0x08, 0x08],
    [0x00, 0x60, 0x60, 0x00, 0x00],
    [0x20, 0x10, 0x08, 0x04, 0x02],
    [0x3e, 0x51, 0x49, 0x45, 0x3e],
    [0x00, 0x42, 0x7f, 0x40, 0x00],
    [0x42, 0x61, 0x51, 0x49, 0x46],
    [0x21, 0x41, 0x45, 0x4b, 0x31],
    [0x18, 0x14, 0x12, 0x7f, 0x10],
    [0x27, 0x45, 0x45, 0x45, 0x39],
    [0x3c, 0x4a, 0x49, 0x49, 0x30],
    [0x01, 0x71, 0x09, 0x05, 0x03],
    [0x36, 0x49, 0x49, 0x49, 0x36],
    [0x06, 0x49, 0x49, 0x29, 0x1e],
    [0x00, 0x36, 0x36, 0x00, 0x00],
    [0x00, 0x56, 0x36, 0x00, 0x00],
    [0x08, 0x14, 0x22, 0x41, 0x00],
    [0x14, 0x14, 0x14, 0x14, 0x14],
    [0x00, 0x41, 0x22, 0x14, 0x08],
    [0x02, 0x01, 0x51, 0x09, 0x06],
    [0x32, 0x49, 0x79, 0x41, 0x3e],
    [0x7e, 0x11, 0x11, 0x11, 0x7e],
    [0x7f, 0x49, 0x49, 0x49, 0x36],
    [0x3e, 0x41, 0x41, 0x41, 0x22],
    [0x7f, 0x41, 0x41, 0x22, 0x1c],
    [0x7f, 0x49, 0x49, 0x49, 0x41],
    [0x7f, 0x09, 0x09, 0x09, 0x01],
    [0x3e, 0x41, 0x49, 0x49, 0x7a],
    [0x7f, 0x08, 0x08, 0x08, 0x7f],
    [0x00, 0x41, 0x7f, 0x41, 0x00],
    [0x20, 0x40, 0x41, 0x3f, 0x01],
    [0x7f, 0x08, 0x14, 0x22, 0x41],
    [0x7f, 0x40, 0x40, 0x40, 0x40],
    [0x7f, 0x02, 0x0c, 0x02, 0x7f],
    [0x7f, 0x04, 0x08, 0x10, 0x7f],
    [0x3e, 0x41, 0x41, 0x41, 0x3e],
    [0x7f, 0x09, 0x09, 0x09, 0x06],
    [0x3e, 0x41, 0x51, 0x21, 0x5e],
    [0x7f, 0x09, 0x19, 0x29, 0x46],
    [0x46, 0x49, 0x49, 0x49, 0x31],
    [0x01, 0x01, 0x7f, 0x01, 0x01],
    [0x3f, 0x40, 0x40, 0x40, 0x3f],
    [0x1f, 0x20, 0x40, 0x20, 0x1f],
    [0x3f, 0x40, 0x38, 0x40, 0x3f],
    [0x63, 0x14, 0x08, 0x14, 0x63],
    [0x07, 0x08, 0x70, 0x08, 0x07],
    [0x61, 0x51, 0x49, 0x45, 0x43],
    [0x00, 0x7f, 0x41, 0x41, 0x00],
    [0x02, 0x04, 0x08, 0x10, 0x20],
    [0x00, 0x41, 0x41, 0x7f, 0x00],
    [0x04, 0x02, 0x01, 0x02, 0x04],
    [0x40, 0x40, 0x40, 0x40, 0x40],
    [0x00, 0x01, 0x02, 0x04, 0x00],
    [0x20, 0x54, 0x54, 0x54, 0x78],
    [0x7f, 0x48, 0x44, 0x44, 0x38],
    [0x38, 0x44, 0x44, 0x44, 0x20],
    [0x38, 0x44, 0x44, 0x48, 0x7f],
    [0x38, 0x54, 0x54, 0x54, 0x18],
    [0x08, 0x7e, 0x09, 0x01, 0x02],
    [0x0c, 0x52, 0x52, 0x52, 0x3e],
    [0x7f, 0x08, 0x04, 0x04, 0x78],
    [0x00, 0x44, 0x7d, 0x40, 0x00],
    [0x20, 0x40, 0x44, 0x3d, 0x00],
    [0x7f, 0x10, 0x28, 0x44, 0x00],
    [0x00, 0x41, 0x7f, 0x40, 0x00],
    [0x7c, 0x04, 0x18, 0x04, 0x78],
    [0x7c, 0x08, 0x04, 0x04, 0x78],
    [0x38, 0x44, 0x44, 0x44, 0x38],
    [0x7c, 0x14, 0x14, 0x14, 0x08],
    [0x08, 0x14, 0x14, 0x18, 0x7c],
    [0x7c, 0x08, 0x04, 0x04, 0x08],
    [0x48, 0x54, 0x54, 0x54, 0x20],
    [0x04, 0x3f, 0x44, 0x40, 0x20],
    [0x3c, 0x40, 0x40, 0x20, 0x7c],
    [0x1c, 0x20, 0x40, 0x20, 0x1c],
    [0x3c, 0x40, 0x30, 0x40, 0x3c],
    [0x44, 0x28, 0x10, 0x28, 0x44],
    [0x0c, 0x50, 0x50, 0x50, 0x3c],
    [0x44, 0x64, 0x54, 0x4c, 0x44],
    [0x00, 0x08, 0x36, 0x41, 0x00],
    [0x00, 0x00, 0x7f, 0x00, 0x00],
    [0x00, 0x41, 0x36, 0x08, 0x00],
    [0x08, 0x04, 0x08, 0x10, 0x08],
];

pub struct UefiConsole {
    output: *mut SimpleTextOutputProtocol,
}

impl UefiConsole {
    pub unsafe fn new(output: *mut SimpleTextOutputProtocol) -> Self {
        Self { output }
    }

    pub unsafe fn print(&self, bytes: &[u8]) {
        serial_write(bytes);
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
            let _ = ((*self.output).output_string)(self.output, buffer.as_ptr());
        }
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

pub unsafe fn install(console: FramebufferConsole) {
    ACTIVE_CONSOLE = Some(console);
}

pub fn write(bytes: &[u8]) {
    serial_write(bytes);
    unsafe {
        if let Some(console) = (&mut *&raw mut ACTIVE_CONSOLE).as_mut() {
            console.write(bytes);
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
    foreground_color: u32,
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

impl FramebufferConsole {
    const SCALE: usize = 2;
    const CHAR_WIDTH: usize = 5 * Self::SCALE + Self::SCALE * 2;
    const CHAR_HEIGHT: usize = 7 * Self::SCALE + Self::SCALE * 2;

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
        Some(Self {
            base: info.base as *mut u8,
            width,
            height,
            stride,
            background_color: encode_color(info.pixel_format, 0x0b, 0x10, 0x20),
            foreground_color: encode_color(info.pixel_format, 0xe6, 0xed, 0xf3),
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
            FONT_5X7[(byte - 32) as usize]
        } else {
            FONT_5X7[0]
        };
        let start_x = column * Self::CHAR_WIDTH + Self::SCALE;
        let start_y = row * Self::CHAR_HEIGHT + Self::SCALE;
        for (font_x, column_bits) in glyph.iter().enumerate() {
            for font_y in 0..7 {
                if column_bits & (1 << font_y) != 0 {
                    self.fill_rectangle(
                        start_x + font_x * Self::SCALE,
                        start_y + font_y * Self::SCALE,
                        Self::SCALE,
                        Self::SCALE,
                        self.foreground_color,
                    );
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
