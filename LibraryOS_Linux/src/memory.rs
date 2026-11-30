use crate::uefi::MemoryDescriptor;
use core::alloc::{GlobalAlloc, Layout};
use core::arch::asm;
use core::ptr;

pub const PAGE_SIZE: usize = 4096;
pub const MAX_PHYSICAL_ADDRESS: usize = 4 * 1024 * 1024 * 1024;
pub const PHYSICAL_MAP_BASE: u64 = 0xffff_8000_0000_0000;
const FRAME_COUNT: usize = MAX_PHYSICAL_ADDRESS / PAGE_SIZE;
const BITMAP_WORDS: usize = FRAME_COUNT / 64;

pub const HEAP_PAGES: usize = 256;
pub const HEAP_SIZE: usize = HEAP_PAGES * PAGE_SIZE;
pub const KERNEL_STACK_PAGES: usize = 128;
pub const KERNEL_STACK_SIZE: usize = KERNEL_STACK_PAGES * PAGE_SIZE;

pub const PRESENT: u64 = 1;
pub const WRITABLE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
const HUGE: u64 = 1 << 7;
pub const NO_EXECUTE: u64 = 1 << 63;

pub fn physical_to_virtual(address: u64) -> *mut u8 {
    (PHYSICAL_MAP_BASE + address) as *mut u8
}

pub struct PhysicalAllocator {
    bitmap: [u64; BITMAP_WORDS],
    free_pages: usize,
    total_pages: usize,
    hint: usize,
}

pub static mut PHYSICAL_ALLOCATOR: PhysicalAllocator = PhysicalAllocator {
    bitmap: [0; BITMAP_WORDS],
    free_pages: 0,
    total_pages: 0,
    hint: 0,
};

impl PhysicalAllocator {
    pub unsafe fn init(&mut self, map: *const u8, map_size: usize, descriptor_size: usize) {
        if descriptor_size < core::mem::size_of::<MemoryDescriptor>() {
            panic!("invalid UEFI memory descriptor size");
        }
        let mut offset = 0usize;
        while offset < map_size {
            let descriptor = &*map.add(offset).cast::<MemoryDescriptor>();
            if descriptor.memory_type == 7 {
                let start = align_up(descriptor.physical_start as usize, PAGE_SIZE);
                let end_unaligned = descriptor
                    .physical_start
                    .checked_add(
                        descriptor
                            .number_of_pages
                            .checked_mul(PAGE_SIZE as u64)
                            .unwrap(),
                    )
                    .unwrap() as usize;
                let end = end_unaligned.min(MAX_PHYSICAL_ADDRESS) & !(PAGE_SIZE - 1);
                if start < end {
                    self.free_range(start / PAGE_SIZE, end / PAGE_SIZE);
                }
            }
            offset += descriptor_size;
        }
        if self.free_pages == 0 {
            panic!("UEFI reported no usable conventional memory");
        }
    }

    fn free_range(&mut self, start_frame: usize, end_frame: usize) {
        let count = end_frame - start_frame;
        self.total_pages += count;
        self.free_pages += count;
        for frame in start_frame..end_frame {
            let word = frame / 64;
            let bit = frame % 64;
            self.bitmap[word] |= 1u64 << bit;
        }
        if self.hint < start_frame {
            self.hint = start_frame;
        }
    }

    pub fn allocate_frame(&mut self) -> Option<u64> {
        for scanned in 0..BITMAP_WORDS {
            let word_index = (self.hint + scanned) % BITMAP_WORDS;
            let mut word = self.bitmap[word_index];
            if word == 0 {
                continue;
            }
            let bit = word.trailing_zeros() as usize;
            word &= !(1u64 << bit);
            self.bitmap[word_index] = word;
            let frame = word_index * 64 + bit;
            self.free_pages -= 1;
            self.hint = (frame + 1) % FRAME_COUNT;
            return Some((frame * PAGE_SIZE) as u64);
        }
        None
    }

    pub fn allocate_contiguous(&mut self, count: usize) -> Option<u64> {
        if count == 0 {
            return Some(0);
        }
        let mut run = 0usize;
        let mut start = 0usize;
        for frame in 0..FRAME_COUNT {
            let word = frame / 64;
            let bit = frame % 64;
            if self.bitmap[word] & (1u64 << bit) != 0 {
                if run == 0 {
                    start = frame;
                }
                run += 1;
                if run == count {
                    for allocated in start..start + count {
                        let word = allocated / 64;
                        let bit = allocated % 64;
                        self.bitmap[word] &= !(1u64 << bit);
                    }
                    self.free_pages -= count;
                    self.hint = (start + count) % FRAME_COUNT;
                    return Some((start * PAGE_SIZE) as u64);
                }
            } else {
                run = 0;
            }
        }
        None
    }

    pub fn free_frame(&mut self, address: u64) {
        let frame = (address as usize) / PAGE_SIZE;
        if frame >= FRAME_COUNT || !(address as usize).is_multiple_of(PAGE_SIZE) {
            return;
        }
        let word = frame / 64;
        let bit = frame % 64;
        if self.bitmap[word] & (1u64 << bit) == 0 {
            self.bitmap[word] |= 1u64 << bit;
            self.free_pages += 1;
        }
    }

    pub fn free_bytes(&self) -> usize {
        self.free_pages * PAGE_SIZE
    }

    pub fn total_bytes(&self) -> usize {
        self.total_pages * PAGE_SIZE
    }
}

pub unsafe fn init_physical(map: *const u8, map_size: usize, descriptor_size: usize) {
    (&mut *&raw mut PHYSICAL_ALLOCATOR).init(map, map_size, descriptor_size);
}

pub fn allocate_frame() -> Option<u64> {
    unsafe { (&mut *&raw mut PHYSICAL_ALLOCATOR).allocate_frame() }
}

pub fn allocate_contiguous(count: usize) -> Option<u64> {
    unsafe { (&mut *&raw mut PHYSICAL_ALLOCATOR).allocate_contiguous(count) }
}

pub fn free_frame(address: u64) {
    unsafe { (&mut *&raw mut PHYSICAL_ALLOCATOR).free_frame(address) }
}

pub fn free_bytes() -> usize {
    unsafe { (&*&raw const PHYSICAL_ALLOCATOR).free_bytes() }
}

pub fn total_bytes() -> usize {
    unsafe { (&*&raw const PHYSICAL_ALLOCATOR).total_bytes() }
}

#[derive(Clone, Copy)]
struct ReservedIdentityRange {
    start: u64,
    end: u64,
}

const MAX_RESERVED_IDENTITY_RANGES: usize = 8;
static mut RESERVED_IDENTITY_RANGES: [ReservedIdentityRange; MAX_RESERVED_IDENTITY_RANGES] =
    [ReservedIdentityRange { start: 0, end: 0 }; MAX_RESERVED_IDENTITY_RANGES];
static mut RESERVED_IDENTITY_RANGE_COUNT: usize = 0;

pub fn reserve_identity_range(start: u64, length: u64) -> Result<(), &'static str> {
    if length == 0 {
        return Ok(());
    }
    let end = start
        .checked_add(length)
        .ok_or("reserved range overflows")?;
    unsafe {
        if RESERVED_IDENTITY_RANGE_COUNT == MAX_RESERVED_IDENTITY_RANGES {
            return Err("too many reserved identity ranges");
        }
        RESERVED_IDENTITY_RANGES[RESERVED_IDENTITY_RANGE_COUNT] =
            ReservedIdentityRange { start, end };
        RESERVED_IDENTITY_RANGE_COUNT += 1;
    }
    Ok(())
}

fn identity_range_reserved(address: u64) -> bool {
    let Some(page_end) = address.checked_add(PAGE_SIZE as u64) else {
        return false;
    };
    unsafe {
        let ranges = &*&raw const RESERVED_IDENTITY_RANGES;
        ranges[..RESERVED_IDENTITY_RANGE_COUNT]
            .iter()
            .any(|range| address < range.end && range.start < page_end)
    }
}

#[derive(Clone, Copy)]
pub struct PageTables {
    root: u64,
}

impl PageTables {
    pub const fn empty() -> Self {
        Self { root: 0 }
    }

    pub fn try_new() -> Result<Self, &'static str> {
        Self::try_create(true)
    }

    pub fn new_bootstrap() -> Self {
        Self::try_create(false).expect("bootstrap page table allocation failed")
    }

    fn try_create(direct_map: bool) -> Result<Self, &'static str> {
        let frame_pointer = |address| {
            if direct_map {
                physical_to_virtual(address)
            } else {
                address as *mut u8
            }
        };
        let mut frames = [0u64; 7];
        for (index, frame) in frames.iter_mut().enumerate() {
            match allocate_frame() {
                Some(address) => *frame = address,
                None => {
                    for allocated in &frames[..index] {
                        free_frame(*allocated);
                    }
                    return Err("page table allocation failed");
                }
            }
        }
        let root_address = frames[0];
        let root = frame_pointer(root_address) as *mut u64;
        let pdp_address = frames[1];
        let pdp = frame_pointer(pdp_address) as *mut u64;
        unsafe {
            ptr::write_bytes(root, 0, PAGE_SIZE);
            ptr::write_bytes(pdp, 0, PAGE_SIZE);
            root.write_volatile(pdp_address | PRESENT | WRITABLE);
        }

        for gigabyte in 0..4 {
            let pd_address = frames[2 + gigabyte];
            let pd = frame_pointer(pd_address) as *mut u64;
            unsafe {
                ptr::write_bytes(pd, 0, PAGE_SIZE);
                pdp.add(gigabyte)
                    .write_volatile(pd_address | PRESENT | WRITABLE);
                for entry in 0..512 {
                    let address = (gigabyte * (1 << 30) + entry * (2 << 20)) as u64;
                    pd.add(entry)
                        .write_volatile(address | PRESENT | WRITABLE | HUGE);
                }
            }
        }

        let direct_pdp_address = frames[6];
        let direct_pdp = frame_pointer(direct_pdp_address) as *mut u64;
        unsafe {
            ptr::write_bytes(direct_pdp, 0, PAGE_SIZE);
            for gigabyte in 0..4 {
                direct_pdp
                    .add(gigabyte)
                    .write_volatile((gigabyte as u64) << 30 | PRESENT | WRITABLE | HUGE);
            }
            root.add(256)
                .write_volatile(direct_pdp_address | PRESENT | WRITABLE);
        }
        Ok(Self { root: root_address })
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn activate(&self) {
        unsafe {
            asm!("mov cr3, {}", in(reg) self.root, options(nostack));
        }
    }

    pub fn map_page(
        &mut self,
        virtual_address: u64,
        physical_address: u64,
        flags: u64,
    ) -> Result<(), &'static str> {
        if !virtual_address.is_multiple_of(PAGE_SIZE as u64)
            || !physical_address.is_multiple_of(PAGE_SIZE as u64)
        {
            return Err("unaligned page mapping");
        }
        if flags & USER != 0 && identity_range_reserved(virtual_address) {
            return Err("user mapping overlaps reserved kernel memory");
        }
        let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
        let pdp_index = ((virtual_address >> 30) & 0x1ff) as usize;
        let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
        let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;

        unsafe {
            let pml4 = physical_to_virtual(self.root) as *mut u64;
            let user = flags & USER != 0;
            let pdp = physical_to_virtual(self.ensure_table(pml4, pml4_index, user)?) as *mut u64;
            let pd = physical_to_virtual(self.ensure_table(pdp, pdp_index, user)?) as *mut u64;
            let pd_entry = pd.add(pd_index).read_volatile();
            let pt = if pd_entry & HUGE != 0 {
                let table_address = allocate_frame().ok_or("page table allocation failed")?;
                let table = physical_to_virtual(table_address) as *mut u64;
                zero_physical(table_address);
                let large_base = virtual_address & !((2usize << 20) as u64 - 1);
                let inherited = PRESENT
                    | WRITABLE
                    | if pd_entry & USER != 0 { USER } else { 0 }
                    | if pd_entry & NO_EXECUTE != 0 {
                        NO_EXECUTE
                    } else {
                        0
                    };
                for index in 0..512 {
                    table
                        .add(index)
                        .write_volatile((large_base + (index * PAGE_SIZE) as u64) | inherited);
                }
                pd.add(pd_index).write_volatile(
                    table_address | PRESENT | WRITABLE | if user { USER } else { 0 },
                );
                table
            } else {
                physical_to_virtual(self.ensure_table(pd, pd_index, user)?) as *mut u64
            };
            pt.add(pt_index)
                .write_volatile(physical_address | PRESENT | flags);
            invalidate(virtual_address);
        }
        Ok(())
    }

    unsafe fn ensure_table(
        &self,
        parent: *mut u64,
        index: usize,
        user: bool,
    ) -> Result<u64, &'static str> {
        let entry = parent.add(index).read_volatile();
        if entry & PRESENT != 0 {
            if entry & HUGE != 0 {
                return Err("unexpected huge page in page-table hierarchy");
            }
            if user && entry & USER == 0 {
                parent.add(index).write_volatile(entry | USER);
            }
            return Ok(entry & 0x000f_ffff_ffff_f000);
        }
        let table = allocate_frame().ok_or("page table allocation failed")?;
        zero_physical(table);
        parent
            .add(index)
            .write_volatile(table | PRESENT | WRITABLE | if user { USER } else { 0 });
        Ok(table)
    }

    pub fn set_page_flags(&mut self, virtual_address: u64, flags: u64) -> Result<(), &'static str> {
        if !virtual_address.is_multiple_of(PAGE_SIZE as u64) {
            return Err("unaligned page protection change");
        }
        if identity_range_reserved(virtual_address) {
            return Err("page protection change overlaps reserved kernel memory");
        }
        let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
        let pdp_index = ((virtual_address >> 30) & 0x1ff) as usize;
        let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
        let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;
        unsafe {
            let pml4 = physical_to_virtual(self.root) as *mut u64;
            let pdp_entry = pml4.add(pml4_index).read_volatile();
            if pdp_entry & PRESENT == 0 {
                return Err("page is not mapped");
            }
            let pdp = physical_to_virtual(pdp_entry & 0x000f_ffff_ffff_f000) as *mut u64;
            let pd_entry = pdp.add(pdp_index).read_volatile();
            if pd_entry & PRESENT == 0 || pd_entry & HUGE != 0 {
                return Err("page is not a 4 KiB user mapping");
            }
            let pd = physical_to_virtual(pd_entry & 0x000f_ffff_ffff_f000) as *mut u64;
            let pt_entry = pd.add(pd_index).read_volatile();
            if pt_entry & PRESENT == 0 || pt_entry & HUGE != 0 {
                return Err("page table is not present");
            }
            let pt = physical_to_virtual(pt_entry & 0x000f_ffff_ffff_f000) as *mut u64;
            let entry = pt.add(pt_index).read_volatile();
            if entry & PRESENT == 0 || entry & USER == 0 {
                return Err("page is not a user mapping");
            }
            pt.add(pt_index)
                .write_volatile((entry & 0x000f_ffff_ffff_f000) | PRESENT | flags);
            invalidate(virtual_address);
        }
        Ok(())
    }

    pub fn unmap_page(&mut self, virtual_address: u64) -> Option<u64> {
        if !virtual_address.is_multiple_of(PAGE_SIZE as u64)
            || identity_range_reserved(virtual_address)
        {
            return None;
        }
        let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
        let pdp_index = ((virtual_address >> 30) & 0x1ff) as usize;
        let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
        let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;
        unsafe {
            let pml4 = physical_to_virtual(self.root) as *mut u64;
            let pdp_entry = pml4.add(pml4_index).read_volatile();
            if pdp_entry & PRESENT == 0 {
                return None;
            }
            let pdp = physical_to_virtual(pdp_entry & 0x000f_ffff_ffff_f000) as *mut u64;
            let pd_entry = pdp.add(pdp_index).read_volatile();
            if pd_entry & PRESENT == 0 || pd_entry & HUGE != 0 {
                return None;
            }
            let pd = physical_to_virtual(pd_entry & 0x000f_ffff_ffff_f000) as *mut u64;
            let pt_entry = pd.add(pd_index).read_volatile();
            if pt_entry & PRESENT == 0 || pt_entry & HUGE != 0 {
                return None;
            }
            let pt = physical_to_virtual(pt_entry & 0x000f_ffff_ffff_f000) as *mut u64;
            let entry = pt.add(pt_index).read_volatile();
            if entry & PRESENT == 0 || entry & USER == 0 {
                return None;
            }
            pt.add(pt_index).write_volatile(0);
            invalidate(virtual_address);
            if Self::page_table_is_empty(pt) {
                pd.add(pd_index).write_volatile(0);
                free_frame(pt_entry & 0x000f_ffff_ffff_f000);
                if Self::page_table_is_empty(pd) {
                    pdp.add(pdp_index).write_volatile(0);
                    free_frame(pd_entry & 0x000f_ffff_ffff_f000);
                    if Self::page_table_is_empty(pdp) {
                        pml4.add(pml4_index).write_volatile(0);
                        free_frame(pdp_entry & 0x000f_ffff_ffff_f000);
                    }
                }
            }
            Some(entry & 0x000f_ffff_ffff_f000)
        }
    }

    unsafe fn page_table_is_empty(table: *const u64) -> bool {
        (0..512).all(|index| table.add(index).read_volatile() == 0)
    }

    pub fn translate(&self, virtual_address: u64) -> Option<(u64, u64)> {
        let pml4_index = ((virtual_address >> 39) & 0x1ff) as usize;
        let pdp_index = ((virtual_address >> 30) & 0x1ff) as usize;
        let pd_index = ((virtual_address >> 21) & 0x1ff) as usize;
        let pt_index = ((virtual_address >> 12) & 0x1ff) as usize;
        unsafe {
            let pml4_entry = physical_to_virtual(self.root)
                .cast::<u64>()
                .add(pml4_index)
                .read_volatile();
            if pml4_entry & PRESENT == 0 {
                return None;
            }
            let pdp = physical_to_virtual(pml4_entry & 0x000f_ffff_ffff_f000) as *const u64;
            let pdp_entry = pdp.add(pdp_index).read_volatile();
            if pdp_entry & PRESENT == 0 {
                return None;
            }
            let pd = physical_to_virtual(pdp_entry & 0x000f_ffff_ffff_f000) as *const u64;
            let pd_entry = pd.add(pd_index).read_volatile();
            if pd_entry & PRESENT == 0 {
                return None;
            }
            if pd_entry & HUGE != 0 {
                return Some((
                    (pd_entry & 0x000f_ffff_ffc0_0000) + (virtual_address & 0x001f_ffff),
                    pd_entry,
                ));
            }
            let pt = physical_to_virtual(pd_entry & 0x000f_ffff_ffff_f000) as *const u64;
            let pt_entry = pt.add(pt_index).read_volatile();
            if pt_entry & PRESENT == 0 {
                return None;
            }
            Some((
                (pt_entry & 0x000f_ffff_ffff_f000) + (virtual_address & 0xfff),
                pt_entry,
            ))
        }
    }

    pub fn user_range_free(&self, start: u64, length: usize) -> bool {
        if length == 0 || !start.is_multiple_of(PAGE_SIZE as u64) {
            return false;
        }
        let Some(end) = (start as usize).checked_add(length) else {
            return false;
        };
        let mut page = start;
        while (page as usize) < end {
            if self.translate(page).is_some() {
                return false;
            }
            page = match page.checked_add(PAGE_SIZE as u64) {
                Some(next) => next,
                None => return false,
            };
        }
        true
    }

    pub fn clone_from(&self) -> Result<Self, &'static str> {
        let mut clone = Self::try_new()?;
        let mut result = Ok(());
        unsafe {
            self.for_each_user_mapping(|virtual_address, physical_address, flags| {
                if result.is_err() {
                    return;
                }
                let Some(frame) = allocate_frame() else {
                    result = Err("out of memory while cloning process");
                    return;
                };
                ptr::copy_nonoverlapping(
                    physical_to_virtual(physical_address),
                    physical_to_virtual(frame),
                    PAGE_SIZE,
                );
                if let Err(error) = clone.map_page(virtual_address, frame, flags) {
                    free_frame(frame);
                    result = Err(error);
                }
            });
        }
        match result {
            Ok(()) => Ok(clone),
            Err(error) => {
                unsafe { clone.destroy() };
                Err(error)
            }
        }
    }

    pub unsafe fn destroy(mut self) {
        let pml4 = physical_to_virtual(self.root) as *const u64;
        for pml4_index in 0..512 {
            let pdp_entry = pml4.add(pml4_index).read_volatile();
            if pdp_entry & PRESENT == 0 || pdp_entry & HUGE != 0 {
                continue;
            }
            let pdp = physical_to_virtual(pdp_entry & 0x000f_ffff_ffff_f000) as *const u64;
            for pdp_index in 0..512 {
                let pd_entry = pdp.add(pdp_index).read_volatile();
                if pd_entry & PRESENT == 0 || pd_entry & HUGE != 0 {
                    continue;
                }
                let pd = physical_to_virtual(pd_entry & 0x000f_ffff_ffff_f000) as *const u64;
                for pd_index in 0..512 {
                    let pt_entry = pd.add(pd_index).read_volatile();
                    if pt_entry & PRESENT == 0 {
                        continue;
                    }
                    if pt_entry & HUGE != 0 {
                        continue;
                    }
                    let pt = physical_to_virtual(pt_entry & 0x000f_ffff_ffff_f000) as *const u64;
                    for pt_index in 0..512 {
                        let entry = pt.add(pt_index).read_volatile();
                        if entry & PRESENT != 0 && entry & USER != 0 {
                            free_frame(entry & 0x000f_ffff_ffff_f000);
                        }
                    }
                    free_frame(pt_entry & 0x000f_ffff_ffff_f000);
                }
                free_frame(pd_entry & 0x000f_ffff_ffff_f000);
            }
            free_frame(pdp_entry & 0x000f_ffff_ffff_f000);
        }
        free_frame(self.root);
        self.root = 0;
    }

    unsafe fn for_each_user_mapping(&self, mut callback: impl FnMut(u64, u64, u64)) {
        let pml4 = physical_to_virtual(self.root) as *const u64;
        for pml4_index in 0..512 {
            let pdp_entry = pml4.add(pml4_index).read_volatile();
            if pdp_entry & PRESENT == 0 || pdp_entry & HUGE != 0 {
                continue;
            }
            let pdp = physical_to_virtual(pdp_entry & 0x000f_ffff_ffff_f000) as *const u64;
            for pdp_index in 0..512 {
                let pd_entry = pdp.add(pdp_index).read_volatile();
                if pd_entry & PRESENT == 0 || pd_entry & HUGE != 0 {
                    continue;
                }
                let pd = physical_to_virtual(pd_entry & 0x000f_ffff_ffff_f000) as *const u64;
                for pd_index in 0..512 {
                    let pt_entry = pd.add(pd_index).read_volatile();
                    if pt_entry & PRESENT == 0 || pt_entry & HUGE != 0 {
                        continue;
                    }
                    let pt = physical_to_virtual(pt_entry & 0x000f_ffff_ffff_f000) as *const u64;
                    for pt_index in 0..512 {
                        let entry = pt.add(pt_index).read_volatile();
                        if entry & PRESENT != 0 && entry & USER != 0 {
                            let virtual_address = (pml4_index as u64) << 39
                                | (pdp_index as u64) << 30
                                | (pd_index as u64) << 21
                                | (pt_index as u64) << 12;
                            callback(
                                virtual_address,
                                entry & 0x000f_ffff_ffff_f000,
                                entry & (PRESENT | WRITABLE | USER | NO_EXECUTE),
                            );
                        }
                    }
                }
            }
        }
    }
}

pub fn set_page_flags(virtual_address: u64, flags: u64) -> Result<(), &'static str> {
    unsafe { (&mut *&raw mut PAGE_TABLES).set_page_flags(virtual_address, flags) }
}

pub fn unmap_page(virtual_address: u64) -> Option<u64> {
    unsafe { (&mut *&raw mut PAGE_TABLES).unmap_page(virtual_address) }
}

pub fn unmap_user_range(start: u64, length: usize) {
    if length == 0 {
        return;
    }
    let mut page = start & !(PAGE_SIZE as u64 - 1);
    let end = match (start as usize).checked_add(length) {
        Some(end) => end as u64,
        None => return,
    };
    while page < end {
        if let Some(frame) = unmap_page(page) {
            free_frame(frame);
        }
        page = match page.checked_add(PAGE_SIZE as u64) {
            Some(next) => next,
            None => break,
        };
    }
}

pub fn protect_user_range(start: u64, length: usize, flags: u64) -> Result<(), &'static str> {
    if length == 0 {
        return Ok(());
    }
    if !start.is_multiple_of(PAGE_SIZE as u64) {
        return Err("unaligned protection range");
    }
    let mut page = start;
    let end = (start as usize)
        .checked_add(length)
        .ok_or("protection range overflows")? as u64;
    while page < end {
        if !unsafe { user_buffer_ok(page, PAGE_SIZE, USER) } {
            return Err("protection range is not user memory");
        }
        page = match page.checked_add(PAGE_SIZE as u64) {
            Some(next) => next,
            None => return Err("protection range overflows"),
        };
    }
    page = start;
    while page < end {
        set_page_flags(page, flags)?;
        page += PAGE_SIZE as u64;
    }
    Ok(())
}

pub fn user_range_free(start: u64, length: usize) -> bool {
    if length == 0 || !start.is_multiple_of(PAGE_SIZE as u64) {
        return false;
    }
    let Some(end) = (start as usize).checked_add(length) else {
        return false;
    };
    let tables = unsafe { &*&raw const PAGE_TABLES };
    let mut page = start;
    while (page as usize) < end {
        if tables.translate(page).is_some() {
            return false;
        }
        page = match page.checked_add(PAGE_SIZE as u64) {
            Some(next) => next,
            None => return false,
        };
    }
    true
}

pub unsafe fn user_buffer_ok(address: u64, length: usize, required_flags: u64) -> bool {
    if length == 0 {
        return true;
    }
    let Some(last) = address.checked_add(length as u64 - 1) else {
        return false;
    };
    let tables = &*&raw const PAGE_TABLES;
    let mut page = address & !0xfff;
    loop {
        let Some((_, flags)) = tables.translate(page) else {
            return false;
        };
        if flags & required_flags != required_flags {
            return false;
        }
        if page >= last & !0xfff {
            return true;
        }
        page = match page.checked_add(PAGE_SIZE as u64) {
            Some(next) => next,
            None => return false,
        };
    }
}

pub static mut PAGE_TABLES: PageTables = PageTables { root: 0 };

pub unsafe fn set_page_tables(tables: PageTables) {
    PAGE_TABLES = tables;
}

pub fn map_page(
    virtual_address: u64,
    physical_address: u64,
    flags: u64,
) -> Result<(), &'static str> {
    unsafe { (&mut *&raw mut PAGE_TABLES).map_page(virtual_address, physical_address, flags) }
}

pub unsafe fn user_slice<'a>(address: u64, length: usize) -> Option<&'a [u8]> {
    if length == 0 {
        return Some(&[]);
    }
    if !user_buffer_ok(address, length, USER) {
        return None;
    }
    Some(core::slice::from_raw_parts(address as *const u8, length))
}

pub unsafe fn user_slice_mut<'a>(address: u64, length: usize) -> Option<&'a mut [u8]> {
    if length == 0 {
        return Some(&mut []);
    }
    if !user_buffer_ok(address, length, USER | WRITABLE) {
        return None;
    }
    Some(core::slice::from_raw_parts_mut(address as *mut u8, length))
}

pub unsafe fn read_user_byte(address: u64) -> Option<u8> {
    if !user_buffer_ok(address, 1, USER) {
        return None;
    }
    Some((address as *const u8).read_volatile())
}

pub unsafe fn write_physical_bytes(address: u64, bytes: &[u8]) {
    core::ptr::copy_nonoverlapping(bytes.as_ptr(), physical_to_virtual(address), bytes.len());
}

pub unsafe fn zero_physical(address: u64) {
    ptr::write_bytes(physical_to_virtual(address), 0, PAGE_SIZE);
}

pub unsafe fn invalidate(address: u64) {
    asm!("invlpg [{}]", in(reg) address, options(nostack));
}

pub struct BumpAllocator;

static mut HEAP_NEXT: usize = 0;
static mut HEAP_END: usize = 0;

impl BumpAllocator {
    pub const fn new() -> Self {
        Self
    }
}

pub unsafe fn init_heap(base: *mut u8, size: usize) {
    HEAP_NEXT = base as usize;
    HEAP_END = HEAP_NEXT + size;
}

unsafe impl GlobalAlloc for BumpAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let aligned = match HEAP_NEXT.checked_add(layout.align() - 1) {
            Some(value) => value & !(layout.align() - 1),
            None => return core::ptr::null_mut(),
        };
        let end = match aligned.checked_add(layout.size()) {
            Some(value) => value,
            None => return core::ptr::null_mut(),
        };
        if end > HEAP_END {
            return core::ptr::null_mut();
        }
        HEAP_NEXT = end;
        aligned as *mut u8
    }

    unsafe fn dealloc(&self, _pointer: *mut u8, _layout: Layout) {}
}

#[alloc_error_handler]
fn allocation_failed(_layout: Layout) -> ! {
    crate::console::panic_write(b"LibraryOS: kernel heap exhausted\n");
    crate::arch::x86_64::halt_forever();
}

pub fn align_up(value: usize, alignment: usize) -> usize {
    (value + alignment - 1) & !(alignment - 1)
}
