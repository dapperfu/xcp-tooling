//! The target's memory as the master sees it.

/// An XCP address: 32 bits and an address extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address {
    /// The address, as in the A2L file: the link address of the variable.
    pub address: u32,
    /// The address extension. Most targets ignore it.
    pub extension: u8,
}

impl Address {
    /// An address with extension 0.
    pub const fn new(address: u32) -> Self {
        Self {
            address,
            extension: 0,
        }
    }

    /// An address with an extension.
    pub const fn with_extension(address: u32, extension: u8) -> Self {
        Self { address, extension }
    }

    /// The address `n` bytes further on.
    pub const fn offset(self, n: u32) -> Self {
        Self {
            address: self.address.wrapping_add(n),
            extension: self.extension,
        }
    }
}

/// Which memory the master may read and write, and how an XCP address
/// becomes a pointer (`XCP_READ_ALLOWED`, `XCP_WRITE_ALLOWED` and
/// `XCP_ADDR_TO_PTR` of the C server).
///
/// # Safety
///
/// The server reads every byte `read_allowed` allows and writes every byte
/// `write_allowed` allows, through `pointer`, at any time a command or an
/// event runs. An implementation must allow only memory for which that is
/// sound: mapped, and holding plain data that the rest of the program reads
/// and writes as volatile or through [`Var`](crate::Var).
pub unsafe trait Memory {
    /// Whether the master may read `len` bytes at `at`.
    fn read_allowed(&self, at: Address, len: u32) -> bool;

    /// Whether the master may write `len` bytes at `at`.
    fn write_allowed(&self, at: Address, len: u32) -> bool;

    /// The pointer for an address. The default is the address itself.
    fn pointer(&self, at: Address) -> *mut u8 {
        at.address as usize as *mut u8
    }

    /// Copies memory at `at` into `out`.
    ///
    /// # Safety
    ///
    /// `read_allowed(at, out.len())` must have returned true.
    unsafe fn read(&mut self, at: Address, out: &mut [u8]) {
        let p = self.pointer(at);
        for (i, b) in out.iter_mut().enumerate() {
            // SAFETY: inside the range that was allowed.
            *b = unsafe { p.add(i).read_volatile() };
        }
    }

    /// Copies `data` to memory at `at`.
    ///
    /// # Safety
    ///
    /// `write_allowed(at, data.len())` must have returned true.
    unsafe fn write(&mut self, at: Address, data: &[u8]) {
        let p = self.pointer(at);
        for (i, &b) in data.iter().enumerate() {
            // SAFETY: inside the range that was allowed.
            unsafe { p.add(i).write_volatile(b) };
        }
    }
}

/// Every address may be read and written: the default of the C server. A
/// wrong address from the master is then a fault of the target.
#[derive(Clone, Copy, Debug, Default)]
pub struct Unrestricted(());

impl Unrestricted {
    /// # Safety
    ///
    /// The master must only use addresses of plain data of the program; see
    /// [`Memory`].
    pub const unsafe fn new() -> Self {
        Self(())
    }
}

// SAFETY: the caller of `new` vouched for the master.
unsafe impl Memory for Unrestricted {
    fn read_allowed(&self, _: Address, _: u32) -> bool {
        true
    }

    fn write_allowed(&self, _: Address, _: u32) -> bool {
        true
    }
}

/// A range of memory the master may access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// First address.
    pub base: u32,
    /// Size in bytes.
    pub len: u32,
    /// Whether the master may also write it.
    pub writable: bool,
}

impl Region {
    /// A range the master may read and write (RAM).
    pub const fn read_write(base: u32, len: u32) -> Self {
        Self {
            base,
            len,
            writable: true,
        }
    }

    /// A range the master may only read (flash).
    pub const fn read_only(base: u32, len: u32) -> Self {
        Self {
            base,
            len,
            writable: false,
        }
    }

    const fn contains(&self, address: u32, len: u32) -> bool {
        address >= self.base && len <= self.len && address - self.base <= self.len - len
    }
}

/// The master may access these ranges and nothing else; an address outside
/// them gets an error response. The address extension is ignored.
#[derive(Clone, Copy, Debug)]
pub struct Regions<'a>(&'a [Region]);

impl<'a> Regions<'a> {
    /// # Safety
    ///
    /// Each range must be memory that is sound to access; see [`Memory`].
    pub const unsafe fn new(regions: &'a [Region]) -> Self {
        Self(regions)
    }
}

// SAFETY: the caller of `new` vouched for the ranges.
unsafe impl Memory for Regions<'_> {
    fn read_allowed(&self, at: Address, len: u32) -> bool {
        self.0.iter().any(|r| r.contains(at.address, len))
    }

    fn write_allowed(&self, at: Address, len: u32) -> bool {
        self.0
            .iter()
            .any(|r| r.writable && r.contains(at.address, len))
    }
}
