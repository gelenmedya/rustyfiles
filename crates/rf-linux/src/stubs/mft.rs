//! Linux stand-in for the NTFS Master File Table reader (data types only).

/// What the volume's boot sector says about its layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Boot {
    pub bytes_per_sector: u32,
    pub bytes_per_cluster: u32,
    pub mft_lcn: u64,
    pub record_size: u32,
}

impl Boot {
    pub fn parse(_b: &[u8]) -> Option<Boot> {
        None
    }
}

pub fn fixup(_rec: &mut [u8], _bytes_per_sector: usize) -> bool {
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub parent: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Record {
    pub number: u64,
    pub seq: u16,
    pub base: Option<u64>,
    pub dir: bool,
    pub names: Vec<Name>,
    pub size: u64,
    pub modified: u64,
    pub created: u64,
    pub attrs: u32,
    pub has_size: bool,
    pub security_id: u32,
}

pub const REF_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

pub fn parse_record(_rec: &[u8], _number: u64) -> Option<Record> {
    None
}

pub fn runs(_list: &[u8]) -> Option<Vec<(Option<u64>, u64)>> {
    None
}

pub fn data_runs(_rec: &[u8]) -> Option<Vec<(Option<u64>, u64)>> {
    None
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Entry {
    pub seq: u16,
    pub flags: u8,
    pub attrs: u32,
    pub size: u64,
    pub modified: u64,
}

impl Entry {
    pub const USED: u8 = 1;
    pub const DIR: u8 = 2;

    pub fn used(&self) -> bool {
        self.flags & Self::USED != 0
    }

    pub fn dir(&self) -> bool {
        self.flags & Self::DIR != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub record: u32,
    pub parent: u32,
    off: u32,
    len: u32,
}

#[derive(Default)]
pub struct Table {
    pub entries: Vec<Entry>,
    pub links: Vec<Link>,
    pool: String,
    pub dir_security: Vec<(u32, u32)>,
}

impl Table {
    pub fn add(&mut self, _r: Record) {}

    pub fn name(&self, _l: &Link) -> &str {
        ""
    }

    pub fn file_id(&self, _number: u32) -> u64 {
        0
    }

    pub fn children(&self) -> (Vec<u32>, Vec<u32>) {
        (Vec::new(), Vec::new())
    }

    pub fn memory(&self) -> usize {
        0
    }
}

pub fn read_volume(_volume: &str, _cancel: &std::sync::atomic::AtomicBool) -> std::io::Result<Table> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "reading NTFS volumes is not available on Linux"))
}
