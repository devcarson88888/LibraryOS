use crate::memory::{self, PageTables, NO_EXECUTE, PAGE_SIZE, PRESENT, USER, WRITABLE};
use crate::vfs;

const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_PHDR: u32 = 6;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const USER_STACK_TOP: u64 = 0x0000_7fff_ffff_0000;
const USER_STACK_PAGES: usize = 16;
const MAX_LOAD_SEGMENTS: usize = 128;
const ELF_BASE: u64 = 0x0000_7000_0000_0000;
const ELF_LIMIT: u64 = 0x0000_7800_0000_0000;
const ELF_ALIGNMENT: u64 = 2 * 1024 * 1024;

const AT_NULL: u64 = 0;
const AT_ENTRY: u64 = 9;
const AT_BASE: u64 = 7;
const AT_PHDR: u64 = 3;
const AT_PHENT: u64 = 4;
const AT_PHNUM: u64 = 5;
const AT_PAGESZ: u64 = 6;
const AT_RANDOM: u64 = 25;
const AT_EXECFN: u64 = 31;
const AT_PLATFORM: u64 = 15;
const AT_UID: u64 = 11;
const AT_EUID: u64 = 12;
const AT_GID: u64 = 13;
const AT_EGID: u64 = 14;
const AT_CLKTCK: u64 = 17;
const AT_SECURE: u64 = 23;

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

const EMPTY_PROGRAM_HEADER: ProgramHeader = ProgramHeader {
    segment_type: 0,
    flags: 0,
    offset: 0,
    virtual_address: 0,
    file_size: 0,
    memory_size: 0,
};

const EMPTY_LOAD_SEGMENT: LoadSegment = LoadSegment {
    header: EMPTY_PROGRAM_HEADER,
    first_page: 0,
    last_page: 0,
};

struct LoadedObject {
    entry: u64,
    base: u64,
    end: u64,
    phdr: u64,
    phent: u16,
    phnum: u16,
    interpreter: Option<ProgramHeader>,
}

#[derive(Clone, Copy)]
pub struct LoadedElf {
    pub entry: u64,
    pub stack_pointer: u64,
    pub program_break: u64,
}

pub fn load(
    tables: &mut PageTables,
    image: &[u8],
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Result<LoadedElf, &'static str> {
    if argv.len() > 64 || envp.len() > 64 {
        return Err("too many ELF arguments");
    }
    let main = load_object(tables, image, false)?;
    let interpreter = match main.interpreter {
        Some(header) => {
            let path = read_interp_path(image, header)?;
            let interpreter_image = vfs::lookup(path).ok_or("ELF interpreter is not in the VFS")?;
            Some(load_object(tables, interpreter_image, true)?)
        }
        None => None,
    };

    let stack_pointer = setup_stack(
        tables,
        &main,
        interpreter.as_ref().map(|object| object.base),
        argv,
        envp,
    )?;
    let entry = interpreter
        .as_ref()
        .map(|object| object.entry)
        .unwrap_or(main.entry);
    Ok(LoadedElf {
        entry,
        stack_pointer,
        program_break: align_up_u64(main.end)?,
    })
}

fn load_object(
    tables: &mut PageTables,
    image: &[u8],
    interpreter: bool,
) -> Result<LoadedObject, &'static str> {
    if image.len() < 64 || &image[0..4] != b"\x7fELF" {
        return Err("not an ELF64 file");
    }
    if image[4] != 2 || image[5] != 1 || image[6] != 1 {
        return Err("ELF must be 64-bit little-endian version 1");
    }
    let file_type = read_u16(image, 16)?;
    let machine = read_u16(image, 18)?;
    if (file_type != ET_EXEC && file_type != ET_DYN) || machine != EM_X86_64 {
        return Err("only x86_64 ET_EXEC or ET_DYN files are supported");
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

    let mut load_segments = [EMPTY_LOAD_SEGMENT; MAX_LOAD_SEGMENTS];
    let mut load_count = 0usize;
    let mut interp = None;
    let mut phdr_segment = None;
    let mut minimum_page = u64::MAX;
    let mut maximum_page = 0u64;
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
        match header.segment_type {
            PT_LOAD => {
                if header.file_size > header.memory_size
                    || !is_user_address(header.virtual_address)
                    || header.memory_size == 0
                {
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
                if file_end > image.len() as u64 || !is_user_address(memory_end.saturating_sub(1)) {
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
                minimum_page = minimum_page.min(first_page);
                maximum_page = maximum_page.max(last_page);
                load_segments[load_count] = LoadSegment {
                    header,
                    first_page,
                    last_page,
                };
                load_count += 1;
            }
            PT_INTERP => {
                validate_file_segment(image, header)?;
                if interpreter || header.file_size == 0 || header.file_size > 256 {
                    return Err("invalid ELF interpreter segment");
                }
                interp = Some(header);
            }
            PT_PHDR => {
                validate_file_segment(image, header)?;
                phdr_segment = Some(header);
            }
            _ => {}
        }
    }
    if load_count == 0 {
        return Err("ELF has no loadable segments");
    }

    let span = maximum_page - minimum_page;
    let base = if file_type == ET_DYN {
        allocate_elf_base(tables, span)?
    } else {
        if interpreter {
            return Err("ELF interpreter must be position independent");
        }
        0
    };
    let absolute_entry = entry.checked_add(base).ok_or("ELF entry overflows")?;
    if !is_user_address(absolute_entry) || absolute_entry < 0x1_0000 {
        return Err("ELF entry is outside the user address space");
    }

    let mut executable_entry = false;
    let mut end = 0u64;
    for segment in &load_segments[..load_count] {
        let header = segment.header;
        let virtual_address = header
            .virtual_address
            .checked_add(base)
            .ok_or("ELF segment address overflows")?;
        let first_page = segment
            .first_page
            .checked_add(base)
            .ok_or("ELF segment address overflows")?;
        let last_page = segment
            .last_page
            .checked_add(base)
            .ok_or("ELF segment address overflows")?;
        let memory_end = virtual_address
            .checked_add(header.memory_size)
            .ok_or("ELF segment address overflows")?;
        if !is_user_address(memory_end.saturating_sub(1)) {
            return Err("ELF segment is outside the user address space");
        }
        end = end.max(memory_end);
        if header.flags & PF_X != 0
            && absolute_entry >= virtual_address
            && absolute_entry < memory_end
        {
            executable_entry = true;
        }

        let mut page = first_page;
        while page < last_page {
            if base != 0 && tables.translate(page).is_some() {
                return Err("ELF segment overlaps an existing user mapping");
            }
            let frame = memory::allocate_frame().ok_or("out of memory while loading ELF")?;
            unsafe { memory::zero_physical(frame) };
            let frame_pointer = memory::physical_to_virtual(frame);
            let copy_start = page.max(virtual_address);
            let copy_end = (page + PAGE_SIZE as u64)
                .min(virtual_address + header.file_size)
                .min(memory_end);
            if copy_start < copy_end {
                let source_offset = header.offset + (copy_start - virtual_address);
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
            if let Err(error) = tables.map_page(page, frame, flags) {
                memory::free_frame(frame);
                return Err(error);
            }
            page += PAGE_SIZE as u64;
        }
    }
    if !executable_entry {
        return Err("ELF entry is not in an executable load segment");
    }

    let phdr = match phdr_segment {
        Some(header) => header
            .virtual_address
            .checked_add(base)
            .ok_or("ELF program-header address overflows")?,
        None => {
            let segment = load_segments[..load_count].iter().find(|segment| {
                let file_end = match segment.header.offset.checked_add(segment.header.file_size) {
                    Some(end) => end,
                    None => return false,
                };
                segment.header.offset <= program_header_offset && table_size <= file_end
            });
            match segment {
                Some(segment) => segment
                    .header
                    .virtual_address
                    .checked_add(base)
                    .and_then(|address| {
                        address.checked_add(program_header_offset - segment.header.offset)
                    })
                    .ok_or("ELF program-header address overflows")?,
                None => program_header_offset
                    .checked_add(base)
                    .ok_or("ELF program-header address overflows")?,
            }
        }
    };
    if phdr >= 0x0000_8000_0000_0000 {
        return Err("ELF program headers are outside the user address space");
    }

    Ok(LoadedObject {
        entry: absolute_entry,
        base,
        end,
        phdr,
        phent: program_header_size,
        phnum: program_header_count,
        interpreter: interp,
    })
}

fn allocate_elf_base(tables: &PageTables, span: u64) -> Result<u64, &'static str> {
    if span == 0 || span > ELF_LIMIT - ELF_BASE {
        return Err("ELF image is too large");
    }
    let mut base = ELF_BASE;
    while base < ELF_LIMIT {
        let end = base
            .checked_add(span)
            .ok_or("ELF address range overflows")?;
        if end > ELF_LIMIT {
            break;
        }
        if tables.user_range_free(base, span as usize) {
            return Ok(base);
        }
        base = match base.checked_add(ELF_ALIGNMENT) {
            Some(next) => next,
            None => break,
        };
    }
    Err("no free virtual address range for ELF")
}

fn validate_file_segment(image: &[u8], header: ProgramHeader) -> Result<(), &'static str> {
    let end = header
        .offset
        .checked_add(header.file_size)
        .ok_or("ELF segment overflows")?;
    if end > image.len() as u64 {
        return Err("ELF segment is outside the file");
    }
    Ok(())
}

fn read_interp_path(image: &[u8], header: ProgramHeader) -> Result<&[u8], &'static str> {
    let start = header.offset as usize;
    let end = start
        .checked_add(header.file_size as usize)
        .ok_or("ELF interpreter path overflows")?;
    let bytes = image
        .get(start..end)
        .ok_or("ELF interpreter path is outside the file")?;
    let terminator = bytes
        .iter()
        .position(|&byte| byte == 0)
        .ok_or("ELF interpreter path is not terminated")?;
    if terminator == 0 {
        return Err("ELF interpreter path is empty");
    }
    Ok(&bytes[..terminator])
}

fn setup_stack(
    tables: &mut PageTables,
    main: &LoadedObject,
    interpreter_base: Option<u64>,
    argv: &[&[u8]],
    envp: &[&[u8]],
) -> Result<u64, &'static str> {
    let stack_bottom = USER_STACK_TOP - (USER_STACK_PAGES * PAGE_SIZE) as u64;
    let mut page = stack_bottom;
    while page < USER_STACK_TOP {
        let frame = memory::allocate_frame().ok_or("out of memory for user stack")?;
        unsafe { memory::zero_physical(frame) };
        if let Err(error) = tables.map_page(page, frame, PRESENT | USER | WRITABLE | NO_EXECUTE) {
            memory::free_frame(frame);
            return Err(error);
        }
        page += PAGE_SIZE as u64;
    }

    let random = USER_STACK_TOP - 0x200;
    let platform = USER_STACK_TOP - 0x300;
    unsafe {
        write_bytes_to_tables(
            tables,
            random,
            &[
                0x4c, 0x69, 0x62, 0x72, 0x61, 0x72, 0x79, 0x4f, 0x53, 0x0d, 0x0a, 0x55, 0xef, 0xbe,
                0xad, 0xde,
            ],
        )?;
        write_bytes_to_tables(tables, platform, b"x86_64\0")?;
    }

    let mut string_cursor = USER_STACK_TOP - 0x400;
    let mut argv_pointers = [0u64; 64];
    for (index, argument) in argv.iter().enumerate() {
        string_cursor = string_cursor
            .checked_sub(argument.len() as u64 + 1)
            .ok_or("ELF arguments overflow the user stack")?;
        unsafe { write_bytes_to_tables(tables, string_cursor, argument)? };
        unsafe { write_bytes_to_tables(tables, string_cursor + argument.len() as u64, b"\0")? };
        argv_pointers[index] = string_cursor;
    }
    let mut envp_pointers = [0u64; 64];
    for (index, variable) in envp.iter().enumerate() {
        string_cursor = string_cursor
            .checked_sub(variable.len() as u64 + 1)
            .ok_or("ELF environment overflows the user stack")?;
        unsafe { write_bytes_to_tables(tables, string_cursor, variable)? };
        unsafe { write_bytes_to_tables(tables, string_cursor + variable.len() as u64, b"\0")? };
        envp_pointers[index] = string_cursor;
    }
    if string_cursor < stack_bottom + PAGE_SIZE as u64 {
        return Err("ELF arguments do not fit on the user stack");
    }

    let execfn = argv_pointers[0];
    let mut values = [0u64; 192];
    values[0] = argv.len() as u64;
    let mut count = 1usize;
    values[1..1 + argv.len()].copy_from_slice(&argv_pointers[..argv.len()]);
    count += argv.len();
    values[count] = 0;
    count += 1;
    values[count..count + envp.len()].copy_from_slice(&envp_pointers[..envp.len()]);
    count += envp.len();
    values[count] = 0;
    count += 1;
    for (kind, value) in [
        (AT_PHDR, main.phdr),
        (AT_PHENT, main.phent as u64),
        (AT_PHNUM, main.phnum as u64),
        (AT_PAGESZ, PAGE_SIZE as u64),
        (AT_BASE, interpreter_base.unwrap_or(0)),
        (AT_ENTRY, main.entry),
        (AT_RANDOM, random),
        (AT_EXECFN, execfn),
        (AT_PLATFORM, platform),
        (AT_UID, 0),
        (AT_EUID, 0),
        (AT_GID, 0),
        (AT_EGID, 0),
        (AT_CLKTCK, 100),
        (AT_SECURE, 0),
        (AT_NULL, 0),
    ] {
        values[count] = kind;
        values[count + 1] = value;
        count += 2;
    }

    let Some(vector_top) = string_cursor.checked_sub(count as u64 * 8) else {
        return Err("ELF initial stack vector overflows");
    };
    let stack_pointer = vector_top & !0xf;
    if stack_pointer < stack_bottom {
        return Err("ELF initial stack vector is outside the stack");
    }
    let mut write_pointer = stack_pointer + count as u64 * 8;
    for &value in values[..count].iter().rev() {
        write_pointer -= 8;
        unsafe { write_u64_to_tables(tables, write_pointer, value)? };
    }
    Ok(stack_pointer)
}

unsafe fn write_bytes_to_tables(
    tables: &PageTables,
    address: u64,
    bytes: &[u8],
) -> Result<(), &'static str> {
    let mut written = 0usize;
    while written < bytes.len() {
        let current = address + written as u64;
        let (physical, _) = tables
            .translate(current)
            .ok_or("ELF stack page is not mapped")?;
        let page_offset = (current & 0xfff) as usize;
        let count = (bytes.len() - written).min(PAGE_SIZE - page_offset);
        memory::write_physical_bytes(physical, &bytes[written..written + count]);
        written += count;
    }
    Ok(())
}

unsafe fn write_u64_to_tables(
    tables: &PageTables,
    address: u64,
    value: u64,
) -> Result<(), &'static str> {
    write_bytes_to_tables(tables, address, &value.to_le_bytes())
}

fn is_user_address(address: u64) -> bool {
    (0x1_0000..0x0000_8000_0000_0000).contains(&address)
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
