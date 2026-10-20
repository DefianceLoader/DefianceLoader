//! The game's standard library objects: `std::string`, `std::shared_ptr` and
//! `std::weak_ptr` as the game's DLLs lay them out.
//!
//! The game builds with MSVC against the dynamic CRT (`MSVCP140.dll`, the
//! ucrt heap), so its objects have the MSVC STL's x64 release layouts. Those
//! layouts have not changed since Visual Studio 2015, which is why these types
//! are fixed rather than resolved per build.
//!
//! - [`MsvcString`] reads a game string in place. To give the game a string it
//!   keeps, fill one of its own strings through the `string assign` game
//!   symbol so the game's allocator owns the buffer; a buffer the plugin
//!   allocated is only safe while it is shorter than 16 bytes (inline) or
//!   never freed by the game.
//! - [`RefCount`] is the `shared_ptr` control block. [`retain`], [`release`],
//!   [`release_weak`] and [`lock`] do what `shared_ptr`'s copy, destructor,
//!   `weak_ptr`'s destructor and `weak_ptr::lock` do, so a plugin can hold,
//!   pass and drop the game's shared pointers.
//!
//! The game's own intrusive count (the `strong reference copy` and
//! `strong reference release` game symbols, a count at object+8) is a
//! different scheme and does not use these.
//!
//! The C++ twins are `defiance::msvc::String`, `defiance::msvc::RefCount` and
//! the functions of the same names in `crates/api/include/defiance.hpp`.

use core::ffi::c_void;
use core::sync::atomic::{AtomicI32, Ordering};

/// MSVC's `std::string`: 32 bytes, a 16-byte inline buffer or a heap pointer,
/// then the length and the capacity. The bytes live inline while the capacity
/// is under 16.
#[repr(C)]
pub struct MsvcString {
    storage: [u8; 16],
    /// the length in bytes, without the terminating zero
    pub size: usize,
    /// the bytes the buffer holds before it grows, without the terminating zero
    pub capacity: usize,
}

const _: () = assert!(core::mem::size_of::<MsvcString>() == 32);

impl MsvcString {
    /// The capacity of the inline buffer: a string this long or shorter keeps
    /// its bytes in the object.
    pub const INLINE_CAPACITY: usize = 15;

    /// An empty string, as the game's constructor leaves one.
    pub const fn new() -> Self {
        Self {
            storage: [0; 16],
            size: 0,
            capacity: Self::INLINE_CAPACITY,
        }
    }

    /// A string holding `text` inline, or `None` when it is longer than
    /// [`Self::INLINE_CAPACITY`]. It owns no heap memory, so the game may copy,
    /// assign or destroy it.
    pub fn inline(text: &[u8]) -> Option<Self> {
        if text.len() > Self::INLINE_CAPACITY {
            return None;
        }
        let mut string = Self::new();
        string.storage[..text.len()].copy_from_slice(text);
        string.size = text.len();
        Some(string)
    }

    /// Whether the bytes live in the object rather than on the heap.
    pub fn is_inline(&self) -> bool {
        self.capacity <= Self::INLINE_CAPACITY
    }

    /// The first byte: inside the object, or the heap buffer.
    pub fn data(&self) -> *const u8 {
        if self.is_inline() {
            self.storage.as_ptr()
        } else {
            usize::from_ne_bytes(self.storage[..8].try_into().unwrap()) as *const u8
        }
    }

    /// The string's bytes, without the terminating zero.
    ///
    /// # Safety
    /// `self` must be a live game string that nothing changes while the slice
    /// is held. A pointer from a game object that may be stale should be
    /// checked first; see "Read game memory safely" in
    /// `docs/plugin-authoring.md`.
    pub unsafe fn as_bytes(&self) -> &[u8] {
        if self.size == 0 {
            return &[];
        }
        unsafe { core::slice::from_raw_parts(self.data(), self.size) }
    }
}

impl Default for MsvcString {
    fn default() -> Self {
        Self::new()
    }
}

/// MSVC's `std::_Ref_count_base`, the control block every `shared_ptr` and
/// `weak_ptr` to one object shares. Slot 0 of its vtable destroys the object,
/// slot 1 frees the block. Every strong reference holds one use; the strong
/// references together hold one weak.
#[repr(C)]
pub struct RefCount {
    /// `_Destroy`, `_Delete_this`, then the destructor and `_Get_deleter`
    pub vtable: *const RefCountVtable,
    /// the strong references
    pub uses: AtomicI32,
    /// the weak references, plus one while any strong reference lives
    pub weaks: AtomicI32,
}

/// The first two slots of [`RefCount`]'s vtable. On x64 a member function
/// takes `this` as its first argument in the C convention.
#[repr(C)]
pub struct RefCountVtable {
    /// destroys the object; the block stays for its weak references
    pub destroy: unsafe extern "C" fn(*mut RefCount),
    /// frees the control block
    pub delete_this: unsafe extern "C" fn(*mut RefCount),
}

/// MSVC's `std::shared_ptr<T>` and `std::weak_ptr<T>`: the object and its
/// control block. Which of the two it is depends on how the game holds it;
/// the layout is the same.
#[repr(C)]
#[derive(Debug, PartialEq, Eq)]
pub struct SharedPtr<T = c_void> {
    /// the object, or null
    pub ptr: *mut T,
    /// the control block, or null for an empty pointer
    pub rep: *mut RefCount,
}

const _: () = assert!(core::mem::size_of::<SharedPtr>() == 16);

impl<T> SharedPtr<T> {
    /// An empty pointer.
    pub const fn null() -> Self {
        Self {
            ptr: core::ptr::null_mut(),
            rep: core::ptr::null_mut(),
        }
    }

    /// Whether the pointer names no control block.
    pub fn is_null(&self) -> bool {
        self.rep.is_null()
    }
}

// Copying the two pointers takes no reference; `T` need not be `Copy`.
impl<T> Clone for SharedPtr<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for SharedPtr<T> {}

impl<T> Default for SharedPtr<T> {
    fn default() -> Self {
        Self::null()
    }
}

/// Takes one more strong reference, as copying a `shared_ptr` does. Use it
/// before passing a pointer the plugin keeps to a game function that takes a
/// `shared_ptr` by value, since the callee releases its argument.
///
/// # Safety
/// `pointer` must be a live strong reference or empty.
pub unsafe fn retain<T>(pointer: &SharedPtr<T>) {
    if let Some(rep) = unsafe { pointer.rep.as_ref() } {
        rep.uses.fetch_add(1, Ordering::Relaxed);
    }
}

/// Drops a strong reference and empties `pointer`, as a `shared_ptr`'s
/// destructor does: the last strong reference destroys the object, and the
/// last reference of either kind frees the control block.
///
/// # Safety
/// `pointer` must be a strong reference the plugin owns, or empty.
pub unsafe fn release<T>(pointer: &mut SharedPtr<T>) {
    let rep = std::mem::take(pointer).rep;
    if rep.is_null() {
        return;
    }
    if unsafe { &*rep }.uses.fetch_sub(1, Ordering::AcqRel) == 1 {
        unsafe { ((*(*rep).vtable).destroy)(rep) };
        unsafe { drop_weak(rep) };
    }
}

/// Drops a weak reference and empties `pointer`, as a `weak_ptr`'s destructor
/// does.
///
/// # Safety
/// `pointer` must be a weak reference the plugin owns, or empty.
pub unsafe fn release_weak<T>(pointer: &mut SharedPtr<T>) {
    let rep = std::mem::take(pointer).rep;
    if !rep.is_null() {
        unsafe { drop_weak(rep) };
    }
}

unsafe fn drop_weak(rep: *mut RefCount) {
    if unsafe { &*rep }.weaks.fetch_sub(1, Ordering::AcqRel) == 1 {
        unsafe { ((*(*rep).vtable).delete_this)(rep) };
    }
}

/// A new strong reference from a weak one, or an empty pointer once the object
/// is gone, as `weak_ptr::lock` does. The caller owns the result and drops it
/// with [`release`].
///
/// # Safety
/// `weak` must be a live weak or strong reference, or empty.
pub unsafe fn lock<T>(weak: &SharedPtr<T>) -> SharedPtr<T> {
    let Some(rep) = (unsafe { weak.rep.as_ref() }) else {
        return SharedPtr::null();
    };
    let mut uses = rep.uses.load(Ordering::Relaxed);
    while uses != 0 {
        match rep
            .uses
            .compare_exchange_weak(uses, uses + 1, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => return *weak,
            Err(now) => uses = now,
        }
    }
    SharedPtr::null()
}

/// Whether the object behind `pointer` still lives: false once its last strong
/// reference is gone, as `weak_ptr::expired` reports the opposite.
///
/// # Safety
/// `pointer` must be a live weak or strong reference, or empty.
pub unsafe fn is_alive<T>(pointer: &SharedPtr<T>) -> bool {
    unsafe { pointer.rep.as_ref() }.is_some_and(|rep| rep.uses.load(Ordering::Relaxed) > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[repr(C)]
    struct Block {
        rep: RefCount,
        destroyed: AtomicUsize,
        freed: AtomicUsize,
    }

    unsafe extern "C" fn destroy(rep: *mut RefCount) {
        unsafe { &*(rep as *mut Block) }
            .destroyed
            .fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "C" fn delete_this(rep: *mut RefCount) {
        unsafe { &*(rep as *mut Block) }
            .freed
            .fetch_add(1, Ordering::Relaxed);
    }

    static VTABLE: RefCountVtable = RefCountVtable {
        destroy,
        delete_this,
    };

    fn block() -> Box<Block> {
        Box::new(Block {
            rep: RefCount {
                vtable: &VTABLE,
                uses: AtomicI32::new(1),
                weaks: AtomicI32::new(1),
            },
            destroyed: AtomicUsize::new(0),
            freed: AtomicUsize::new(0),
        })
    }

    fn counts(block: &Block) -> (i32, i32, usize, usize) {
        (
            block.rep.uses.load(Ordering::Relaxed),
            block.rep.weaks.load(Ordering::Relaxed),
            block.destroyed.load(Ordering::Relaxed),
            block.freed.load(Ordering::Relaxed),
        )
    }

    #[test]
    fn strong_and_weak_references_follow_the_stl() {
        let mut block = block();
        let rep = &mut block.rep as *mut RefCount;
        let mut strong = SharedPtr::<c_void> {
            ptr: rep.cast(),
            rep,
        };
        unsafe {
            retain(&strong);
            assert_eq!(counts(&block), (2, 1, 0, 0));
            let mut weak = strong;
            block.rep.weaks.fetch_add(1, Ordering::Relaxed);
            let mut copy = strong;
            release(&mut copy);
            assert!(copy.is_null());
            let mut locked = lock(&weak);
            assert!(!locked.is_null());
            release(&mut locked);
            release(&mut strong);
            assert_eq!(counts(&block), (0, 1, 1, 0));
            assert!(!is_alive(&weak));
            assert!(lock(&weak).is_null());
            release_weak(&mut weak);
        }
        assert_eq!(counts(&block), (0, 0, 1, 1));
    }

    #[test]
    fn strings_read_inline_and_heap_storage() {
        let short = MsvcString::inline(b"turret").unwrap();
        assert!(short.is_inline());
        assert_eq!(unsafe { short.as_bytes() }, b"turret");
        assert!(MsvcString::inline(&[b'x'; 16]).is_none());

        let text = b"a sysname longer than sixteen bytes";
        let mut heap = MsvcString::new();
        heap.storage[..8].copy_from_slice(&(text.as_ptr() as usize).to_ne_bytes());
        heap.size = text.len();
        heap.capacity = text.len();
        assert!(!heap.is_inline());
        assert_eq!(unsafe { heap.as_bytes() }, text);
        assert_eq!(unsafe { MsvcString::new().as_bytes() }, b"");
    }
}
