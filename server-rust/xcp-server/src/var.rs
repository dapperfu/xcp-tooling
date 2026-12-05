//! Annotated variables: the values the master measures and calibrates, and
//! their records in the `xcp_symbols` section (`XCP_MEAS` and `XCP_CAL` of
//! the C server).

use core::ffi::{CStr, c_char};

/// A type the master may read and write byte by byte: every bit pattern is
/// a valid value.
///
/// # Safety
///
/// The type must have no padding and no invalid bit patterns.
pub unsafe trait Scalar: Copy + 'static {}

macro_rules! scalar {
    ($($t:ty),*) => { $(unsafe impl Scalar for $t {})* };
}
scalar!(u8, u16, u32, u64, i8, i16, i32, i64, f32, f64);

// SAFETY: an array of such values has no padding either.
unsafe impl<T: Scalar, const N: usize> Scalar for [T; N] {}

/// A measurement or calibration variable, made by
/// [`#[measurement]`](crate::measurement) and
/// [`#[calibration]`](crate::calibration).
///
/// The value is a plain object in RAM under the variable's name, so that the
/// master addresses it as in a C program. [`Var::get`] and [`Var::set`] are
/// volatile accesses to it: a calibration can change between two reads, and
/// a value wider than the machine word can be read half changed when the
/// server runs in another context. Take a lock around the access where that
/// matters.
pub struct Var<T: 'static> {
    ptr: *mut T,
}

// SAFETY: the value is only reached through volatile reads and writes of a
// type without invalid bit patterns.
unsafe impl<T: Scalar> Sync for Var<T> {}

impl<T: Scalar> Var<T> {
    /// # Safety
    ///
    /// `ptr` must point to a `static mut` that nothing else references.
    #[doc(hidden)]
    pub const unsafe fn from_raw(ptr: *mut T) -> Self {
        Self { ptr }
    }

    /// The value now.
    #[inline]
    pub fn get(&self) -> T {
        // SAFETY: points to a static; any bit pattern is a T.
        unsafe { self.ptr.read_volatile() }
    }

    /// Stores a value.
    #[inline]
    pub fn set(&self, value: T) {
        // SAFETY: points to a static.
        unsafe { self.ptr.write_volatile(value) }
    }

    /// Changes the value: `counter.update(|c| c + 1)`.
    #[inline]
    pub fn update(&self, f: impl FnOnce(T) -> T) {
        self.set(f(self.get()));
    }

    /// Where the value is.
    pub const fn as_ptr(&self) -> *mut T {
        self.ptr
    }

    /// The XCP address of the value: its address, on targets with 32 bit
    /// addresses and on hosts linked below 4 GiB.
    pub fn address(&self) -> u32 {
        self.ptr as usize as u32
    }
}

/// What a [`Symbol`] describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// A value to watch (`XCP_SYM_MEAS`).
    Measurement = 1,
    /// A value to tune (`XCP_SYM_CAL`).
    Calibration = 2,
}

/// The record of an annotated variable in linker section `xcp_symbols`, with
/// the layout of the C server's `xcp_symbol_t`, so that `xcp-a2l` reads the
/// images of both.
#[repr(C)]
pub struct Symbol {
    name: *const c_char,
    event: *const c_char,
    kind: u8,
    type_tag: u8,
    size: u16,
    addr: *const (),
}

// SAFETY: the pointers are to statics that are never written through them.
unsafe impl Sync for Symbol {}

impl Symbol {
    /// A record. `event` is empty for a calibration.
    #[doc(hidden)]
    pub const fn new(
        name: &'static CStr,
        event: &'static CStr,
        kind: Kind,
        size: usize,
        addr: *const (),
    ) -> Self {
        assert!(
            size <= u16::MAX as usize,
            "variable too large for an XCP symbol record"
        );
        Self {
            name: name.as_ptr(),
            event: event.as_ptr(),
            kind: kind as u8,
            type_tag: 0,
            size: size as u16,
            addr,
        }
    }

    /// The variable's name.
    pub fn name(&self) -> &'static CStr {
        // SAFETY: set from a &'static CStr.
        unsafe { CStr::from_ptr(self.name) }
    }

    /// The name of the event channel that samples a measurement; empty for
    /// a calibration.
    pub fn event(&self) -> &'static CStr {
        // SAFETY: set from a &'static CStr.
        unsafe { CStr::from_ptr(self.event) }
    }

    /// Measurement or calibration.
    pub fn kind(&self) -> Kind {
        if self.kind == Kind::Calibration as u8 {
            Kind::Calibration
        } else {
            Kind::Measurement
        }
    }

    /// The variable's size in bytes.
    pub fn size(&self) -> usize {
        self.size as usize
    }

    /// The variable's address.
    pub fn address(&self) -> *const () {
        self.addr
    }
}

/// The records of all annotated variables of the program
/// (`xcp_symbol_count()` of the C server is `symbols().len()`).
///
/// Calling this is also what makes GNU ld keep the records when it discards
/// unused sections. ld.lld needs `-z nostart-stop-gc` in addition (cargo:
/// `-C link-arg=-Wl,-z,nostart-stop-gc`, or `-C link-arg=-z -C
/// link-arg=nostart-stop-gc` when the linker is called directly).
///
/// A program that calls this must annotate at least one variable: without a
/// record the linker does not define the section's bounds.
#[inline(always)]
pub fn symbols() -> &'static [Symbol] {
    unsafe extern "C" {
        static __start_xcp_symbols: Symbol;
        static __stop_xcp_symbols: Symbol;
    }
    // SAFETY: the linker defines both for a section whose name is a C
    // identifier; the section holds only Symbol records.
    unsafe {
        let start = &raw const __start_xcp_symbols;
        let stop = &raw const __stop_xcp_symbols;
        core::slice::from_raw_parts(start, stop.offset_from(start) as usize)
    }
}
