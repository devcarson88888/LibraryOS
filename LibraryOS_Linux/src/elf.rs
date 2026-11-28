use crate::memory::{self, NO_EXECUTE, PAGE_SIZE, PRESENT, USER, WRITABLE};

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const USER_STACK_TOP: u64 = 0x0000_7fff_ffff_0000;
const USER_STACK_PAGES: usize = 16;
const MAX_LOAD_SEGMENTS: usize = 128;

#[derive(Clone, Copy)]
struct ProgramHeader {
    segment_type: u32,
    flags: u32,
    offset: u64,
    virtual_address: u64,
    file_size: u64,
    memory_size: u64,
}

#[derive(Clone, Copy)]
struct LoadSegment {
    header: ProgramHeader,
    first_page: u64,
    last_page: u64,
}

const EMPTY_LOAD_SEGMENT: LoadSegment = LoadSegment {
    header: ProgramHeader {
        segment_type: 0,
        flags: 0,
        offset: 0,
        virtual_address: 0,
        file_size: 0,
        memory_size: 0,
    },
    first_page: 0,
    last_page: 0,
};

pub struct LoadedElf {
    pub entry: u64,
    pub stack_pointer: u64,
}

pub fn load(image: &[u8]) -> Result<LoadedElf, &'static str> {
    if image.len() < 64 || &image[0..4] != b"\x7fELF" {
        return Err("not an ELF64 file");
    }
    if image[4] != 2 || image[5] != 1 || image[6] != 1 {
        return Err("ELF must be 64-bit little-endian version 1");
    }
    let file_type = read_u16(image, 16)?;
    let machine = read_u16(image, 18)?;
    if file_type != ET_EXEC || machine != EM_X86_64 {
        return Err("only static x86_64 ET_EXEC files are supported");
    }

    let entry = read_u64(image, 24)?;
    let program_header_offset = read_u64(image, 32)?;
    let program_header_size = read_u16(image, 54)?;
    let program_header_count = read_u16(image, 56)?;
    if program_header_size < 56
        || program_header_count == 0
        || program_header_count as usize > MAX_LOAD_SEGMENTS
    {
        return Err("invalid ELF program-header table");
    }
    let table_size = program_header_offset
        .checked_add((program_header_size as u64) * (program_header_count as u64))
        .ok_or("ELF program-header table overflows")?;
    if table_size > image.len() as u64 {
        return Err("ELF program-header table is outside the file");
    }
    if !is_user_address(entry) || entry < 0x1_0000 {
        return Err("ELF entry is outside the user address space");
    }

    let mut executable_entry = false;
    let mut load_segments = [EMPTY_LOAD_SEGMENT; MAX_LOAD_SEGMENTS];
    let mut load_count = 0usize;
    let stack_bottom = USER_STACK_TOP - (USER_STACK_PAGES * PAGE_SIZE) as u64;
    for index in 0..program_header_count {
        let offset = program_header_offset + (index as u64) * (program_header_size as u64);
        let header = ProgramHeader {
            segment_type: read_u32(image, offset as usize)?,
            flags: read_u32(image, (offset + 4) as usize)?,
            offset: read_u64(image, (offset + 8) as usize)?,
            virtual_address: read_u64(image, (offset + 16) as usize)?,
            file_size: read_u64(image, (offset + 32) as usize)?,
            memory_size: read_u64(image, (offset + 40) as usize)?,
        };
        if header.segment_type != PT_LOAD {
            continue;
        }
        if header.file_size > header.memory_size || !is_user_address(header.virtual_address) {
            return Err("invalid ELF load segment");
        }
        let file_end = header
            .offset
            .checked_add(header.file_size)
            .ok_or("ELF file segment overflows")?;
        let memory_end = header
            .virtual_address
            .checked_add(header.memory_size)
            .ok_or("ELF memory segment overflows")?;
        if file_end > image.len() as u64
            || !is_user_address(memory_end.saturating_sub(1))
            || header.memory_size == 0
        {
            return Err("ELF load segment is outside valid bounds");
        }

        let first_page = header.virtual_address & !0xfff;
        let last_page = align_up_u64(memory_end)?;
        for previous in &load_segments[..load_count] {
            if first_page < previous.last_page && previous.first_page < last_page {
                return Err("ELF load segments overlap at page granularity");
            }
        }
        if first_page < USER_STACK_TOP && stack_bottom < last_page {
            return Err("ELF load segment overlaps the initial user stack");
        }
        if header.flags & PF_X != 0 && entry >= header.virtual_address && entry < memory_end {
            executable_entry = true;
        }
        load_segments[load_count] = LoadSegment {
            header,
            first_page,
            last_page,
        };
        load_count += 1;
    }

    for segment in &load_segments[..load_count] {
        let header = segment.header;
        let mut page = segment.first_page;
        while page < segment.last_page {
            let frame = memory::allocate_frame().ok_or("out of memory while loading ELF")?;
            unsafe { memory::zero_physical(frame) };
            let frame_pointer = frame as *mut u8;

            let copy_start = page.max(header.virtual_address);
            let copy_end = (page + PAGE_SIZE as u64)
                .min(header.virtual_address + header.file_size)
                .min(header.virtual_address + header.memory_size);
            if copy_start < copy_end {
                let source_offset = header.offset + (copy_start - header.virtual_address);
                let length = (copy_end - copy_start) as usize;
                if source_offset as usize + length > image.len() {
                    memory::free_frame(frame);
                    return Err("ELF segment copy exceeds file size");
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        image.as_ptr().add(source_offset as usize),
                        frame_pointer.add((copy_start - page) as usize),
                        length,
                    );
                }
            }

            let flags = PRESENT
                | USER
                | if header.flags & PF_W != 0 {
                    WRITABLE
                } else {
                    0
                }
                | if header.flags & PF_X == 0 {
                    NO_EXECUTE
                } else {
                    0
                };
            if let Err(error) = memory::map_page(page, frame, flags) {
                memory::free_frame(frame);
                return Err(error);
            }
            page += PAGE_SIZE as u64;
        }
    }
    if !executable_entry {
        return Err("ELF entry is not in an executable load segment");
    }

    let stack_pointer = setup_stack()?;
    Ok(LoadedElf {
        entry,
        stack_pointer,
    })
}

fn setup_stack() -> Result<u64, &'static str> {
    let stack_bottom = USER_STACK_TOP - (USER_STACK_PAGES * PAGE_SIZE) as u64;
    let mut page = stack_bottom;
    while page < USER_STACK_TOP {
        let frame = memory::allocate_frame().ok_or("out of memory for user stack")?;
        unsafe { memory::zero_physical(frame) };
        if let Err(error) = memory::map_page(page, frame, PRESENT | USER | WRITABLE | NO_EXECUTE) {
            memory::free_frame(frame);
            return Err(error);
        }
        page += PAGE_SIZE as u64;
    }

    let argv0 = USER_STACK_TOP - 0x100;
    unsafe { memory::write_user_bytes(argv0, b"/init\0") };
    let mut stack_pointer = USER_STACK_TOP - 0x1000;
    for value in [0u64, 0, PAGE_SIZE as u64, 6, 0, 0, argv0, 1] {
        stack_pointer -= 8;
        unsafe { memory::write_user_u64(stack_pointer, value) };
    }
    Ok(stack_pointer)
}

fn is_user_address(address: u64) -> bool {
    address < 0x0000_8000_0000_0000
}

fn align_up_u64(value: u64) -> Result<u64, &'static str> {
    value
        .checked_add(0xfff)
        .map(|aligned| aligned & !0xfff)
        .ok_or("address alignment overflow")
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, &'static str> {
    let data = bytes.get(offset..offset + 2).ok_or("truncated ELF file")?;
    Ok(u16::from_le_bytes([data[0], data[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, &'static str> {
    let data = bytes.get(offset..offset + 4).ok_or("truncated ELF file")?;
    Ok(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, &'static str> {
    let data = bytes.get(offset..offset + 8).ok_or("truncated ELF file")?;
    Ok(u64::from_le_bytes([
        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
    ]))
}
