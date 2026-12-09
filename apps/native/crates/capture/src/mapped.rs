//! The producer's memory, mapped once per buffer rather than once per frame.
//!
//! A PipeWire capture stream hands the same buffers back frame after frame, so a
//! mapping taken on the first frame is the one every later frame reads. Doing it
//! per frame would be a `mmap` and a page-table walk per picture for no gain, and
//! a copy into a `Vec` would be a second copy of the screen on every frame — this
//! crate takes neither: [`Mapping`] keeps one mapping per buffer id and hands out
//! a borrowed slice of it.
//!
//! `spa_data` describes the memory as an `fd`, a page-aligned `mapoffset` and a
//! `maxsize`, and the chunk that arrives with each frame indexes into it. The
//! offset is therefore part of the mapping's address rather than of the slice, and
//! a mapping is dropped when its buffer is removed.

use std::collections::HashMap;
use std::io;

/// One buffer's mapping, held until the buffer is removed.
struct Slot {
    /// The mapping's own start, which is what `munmap` must be given: page-aligned,
    /// unlike the region the caller asked for.
    base: *mut u8,
    /// The mapping's whole length, offset included.
    mapped: usize,
    /// Where the region the caller asked for starts inside the mapping.
    skip: usize,
    /// The caller's length, which is what a chunk's offsets wrap within.
    len: usize,
}

/// One mapping per buffer id, dropped with the value.
#[derive(Default)]
pub struct Mapping {
    slots: HashMap<u32, Slot>,
    maps: u64,
}

// Safety: a `Slot`'s pointer is owned by this value alone and only reached through
// `&self`/`&mut self`, so exclusive ownership is what makes it safe to move to
// another thread. Nothing here shares one mapping between two threads.
unsafe impl Send for Mapping {}

impl Mapping {
    /// Maps `fd`'s region at `offset` for `size` bytes, once for `id`. A second
    /// call for a buffer already mapped answers `Ok(())` without asking the kernel
    /// again, which is what keeps the cost per frame at zero.
    pub fn map(&mut self, id: u32, fd: i32, offset: u64, size: usize) -> io::Result<()> {
        if self.slots.contains_key(&id) {
            return Ok(());
        }
        if size == 0 || fd < 0 {
            return Err(io::Error::other("the buffer offers no memory to map"));
        }
        let slot = imp::map(fd, offset, size)?;
        self.maps += 1;
        self.slots.insert(id, slot);
        Ok(())
    }

    /// The mapped bytes, or `None` when this buffer was never mapped or was
    /// removed.
    pub fn region(&self, id: u32) -> Option<&[u8]> {
        let slot = self.slots.get(&id)?;
        // Safety: `base + skip` is inside the live mapping of `mapped` bytes owned by
        // this value, `len` bytes of it are the producer's region, and the borrow
        // ties the slice to `&self`, so it cannot outlive the mapping.
        let start = unsafe { slot.base.add(slot.skip) };
        Some(unsafe { std::slice::from_raw_parts(start, slot.len) })
    }

    /// Drops one buffer's mapping. Removing a buffer that is not mapped is not an
    /// error: the producer may remove a buffer before the first frame reaches it.
    pub fn release(&mut self, id: u32) {
        if let Some(slot) = self.slots.remove(&id) {
            imp::unmap(slot);
        }
    }

    /// How many buffers are mapped right now.
    pub fn live(&self) -> usize {
        self.slots.len()
    }

    /// How many times the kernel has been asked to map something, which is one per
    /// buffer however many frames it carried.
    pub fn maps(&self) -> u64 {
        self.maps
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        for (_, slot) in self.slots.drain() {
            imp::unmap(slot);
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Slot;
    use std::io;

    /// Page size for the alignment `mmap` demands of its offset.
    fn page_size() -> u64 {
        // Safety: `sysconf` with `_SC_PAGESIZE` has no preconditions and cannot
        // fail for this argument on Linux.
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        u64::try_from(size)
            .ok()
            .filter(|size| *size > 0)
            .unwrap_or(4096)
    }

    pub(super) fn map(fd: i32, offset: u64, size: usize) -> io::Result<Slot> {
        let page = page_size();
        let aligned = offset - offset % page;
        let delta = usize::try_from(offset - aligned)
            .map_err(|_| io::Error::other("the buffer's offset does not fit a mapping"))?;
        let len = size
            .checked_add(delta)
            .ok_or_else(|| io::Error::other("the buffer's size does not fit a mapping"))?;
        // Safety: `fd` is the producer's descriptor for as long as the buffer
        // exists, `aligned` is a multiple of the page size, and the mapping is
        // owned by the `Slot` that this value drops.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd,
                i64::try_from(aligned).map_err(|_| io::Error::other("offset overflow"))?,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Slot {
            base: base as *mut u8,
            mapped: len,
            skip: delta,
            len: size,
        })
    }

    pub(super) fn unmap(slot: Slot) {
        // Safety: `base` and `mapped` are the mapping this `Slot` created, and it is
        // unmapped once. `base` is what `mmap` returned, so it is page-aligned as
        // `munmap` requires; the region's own offset lives in `skip`.
        unsafe {
            libc::munmap(slot.base as *mut libc::c_void, slot.mapped);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::Slot;
    use std::io;

    /// Capture is a Linux path; the stub exists so the crate still builds elsewhere.
    pub(super) fn map(_fd: i32, _offset: u64, _size: usize) -> io::Result<Slot> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub(super) fn unmap(_slot: Slot) {}
}
