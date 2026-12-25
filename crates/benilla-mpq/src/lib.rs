//! A read-only MPQ reader for the 3.3.5a `Data/` chain: format V1/V2, every file stored whole,
//! `COMPRESS`-flagged and sectored, or single-unit (one sector the size of the file, no offset
//! table), plain or encrypted; no PTCH patches. Anything else is a hard error.
//!
//! An encrypted file (any flag of `0xf0000`) is decrypted as 12340 does: its key is the hash of its
//! base name (`0x460b80`), offset by its position and size under `FIX_KEY` (`0x20000`); the sector
//! offset table decrypts with the key less one (`0x459a75`) and sector `i` with the key plus `i`,
//! whole words only (`0x459bfe`).
//!
//! The patch archives carry delete markers (flag `0x02000000`, size 0): the path is deleted from
//! the composite chain. [`Archive::contains`] reports one present and [`Archive::read_file`]
//! refuses it with [`Error::NotFound`], so a chain walker asks [`Archive::is_delete_marker`] and
//! stops there.
//!
//! [`Archive`] is a cheap `Arc` handle; reads use positional I/O (`read_at` on Unix; a pool of
//! pre-opened `File` handles with `seek_read` on Windows, avoiding both per-read `open`/`stat`/
//! `close` syscalls and Windows's synchronous file-object serialization).
//! [`Archive::open_file`] reads one file in place, a sector at a time, for a stream.
//! Every allocation sized from a header count or a sector length is capped by the file's size, so
//! a lying header fails with [`Error::Corrupt`].

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use benilla_bytes::{capped, ByteExt};

mod crypto;
use crypto::{decrypt_block, hash_string, hash_type};

/// `MPQ\x1A` as a little-endian `u32`: the archive header signature.
const SIGNATURE: u32 = 0x1A51_504D;
/// `MPQ\x1B`: a user-data header, which points past itself to the real one.
const USERDATA_SIGNATURE: u32 = 0x1B51_504D;

const FLAG_IMPLODE: u32 = 0x0000_0100;
const FLAG_COMPRESS: u32 = 0x0000_0200;
#[cfg(test)]
const FLAG_ENCRYPTED: u32 = 0x0001_0000;
/// The flags 12340 keys a file under: any of them makes it encrypted (`0x460b80`).
const ENCRYPTED_MASK: u32 = 0x000F_0000;
/// The file key is offset by the file's position and size.
const FLAG_FIX_KEY: u32 = 0x0002_0000;
const FLAG_SINGLE_UNIT: u32 = 0x0100_0000;
/// A patch archive's delete marker (size 0): the path is deleted from the composite chain.
const FLAG_DELETE_MARKER: u32 = 0x0200_0000;
const FLAG_EXISTS: u32 = 0x8000_0000;

/// Hash-table sentinels.
const HASH_EMPTY: u32 = 0xFFFF_FFFF; // never used: ends the probe
const HASH_DELETED: u32 = 0xFFFF_FFFE; // deleted: skip, keep probing

/// One decrypted hash-table entry (16 bytes on disk).
#[derive(Clone, Copy)]
struct HashEntry {
    name_a: u32,
    name_b: u32,
    block_index: u32,
}

/// One decrypted block-table entry (16 bytes on disk).
#[derive(Clone, Copy)]
struct BlockEntry {
    file_pos: u32,
    /// The stored length; a single-unit file's one sector, which has no offset table to size it.
    compressed_size: u32,
    file_size: u32,
    flags: u32,
}

/// An archive's index, parsed once and immutable, shared behind an `Arc`.
struct Index {
    path: PathBuf,
    /// Platform-tuned positional reader (single `File` on Unix; pooled handles on Windows).
    readers: ReaderPool,
    /// Archive byte length cached at open time.
    file_len: u64,
    /// Byte offset of the MPQ header in the file: 0 in 1.12 data, but found, not assumed.
    archive_offset: u64,
    /// The uncompressed sector size, `512 << block_size`.
    sector_size: usize,
    hash_table: Vec<HashEntry>,
    block_table: Vec<BlockEntry>,
}

#[cfg(unix)]
struct ReaderPool {
    file: File,
}

#[cfg(unix)]
impl ReaderPool {
    fn new(_path: PathBuf, file: File) -> Self {
        Self { file }
    }

    fn read_exact_at(&self, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        while !buf.is_empty() {
            match self.file.read_at(buf, offset) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "failed to fill whole buffer",
                    ));
                }
                Ok(n) => {
                    offset += n as u64;
                    buf = &mut buf[n..];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// On Windows, a synchronous `File` handle serializes concurrent `seek_read` calls on the kernel
/// file object (`FO_SYNCHRONOUS_IO`). Pooling pre-opened handles avoids both per-read
/// `CreateFileW`/`CloseHandle` syscalls and cross-thread kernel serialization.
#[cfg(windows)]
struct ReaderPool {
    path: PathBuf,
    pool: std::sync::Mutex<Vec<File>>,
}

#[cfg(windows)]
impl ReaderPool {
    const MAX_POOLED: usize = 32;

    fn new(path: PathBuf, file: File) -> Self {
        Self {
            path,
            pool: std::sync::Mutex::new(vec![file]),
        }
    }

    fn checkout(&self) -> io::Result<File> {
        if let Some(f) = self.pool.lock().unwrap_or_else(|p| p.into_inner()).pop() {
            return Ok(f);
        }
        File::open(&self.path)
    }

    fn checkin(&self, file: File) {
        let mut guard = self.pool.lock().unwrap_or_else(|p| p.into_inner());
        if guard.len() < Self::MAX_POOLED {
            guard.push(file);
        }
    }

    fn read_exact_at(&self, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        struct Guard<'a> {
            pool: &'a ReaderPool,
            file: Option<File>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                if let Some(f) = self.file.take() {
                    self.pool.checkin(f);
                }
            }
        }
        let guard = Guard {
            pool: self,
            file: Some(self.checkout()?),
        };
        let file = guard.file.as_ref().expect("checked out");
        while !buf.is_empty() {
            match file.seek_read(buf, offset) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "failed to fill whole buffer",
                    ));
                }
                Ok(n) => {
                    offset += n as u64;
                    buf = &mut buf[n..];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// An open MPQ archive, a cheap `Clone + Send + Sync` handle.
#[derive(Clone)]
pub struct Archive {
    index: Arc<Index>,
}

/// A read error; anything outside the 1.12.1 envelope surfaces here.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    NotMpq,
    NotFound(String),
    /// A file or codec shape 1.12.1 data does not contain.
    Unsupported(String),
    Decompress(String),
    /// A count or length claims more than the archive file holds: a corrupt or truncated archive.
    Corrupt(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::NotMpq => write!(f, "not an MPQ archive (no header signature found)"),
            Error::NotFound(n) => write!(f, "file not in archive: {n}"),
            Error::Unsupported(m) => write!(f, "unsupported: {m}"),
            Error::Decompress(m) => write!(f, "decompress: {m}"),
            Error::Corrupt(m) => write!(f, "corrupt archive: {m}"),
        }
    }
}

impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

type Result<T> = std::result::Result<T, Error>;

/// An encrypted file's key: the hash of its base name, then, under `FIX_KEY`, offset by its
/// position in the archive and its size.
fn file_key(name: &str, block: &BlockEntry) -> u32 {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let key = hash_string(base, hash_type::FILE_KEY);
    if block.flags & FLAG_FIX_KEY != 0 {
        key.wrapping_add(block.file_pos) ^ block.file_size
    } else {
        key
    }
}

/// Decrypt `bytes` in place as little-endian words with `key`; a trailing partial word is not
/// encrypted and stays as it is.
fn decrypt_bytes(bytes: &mut [u8], key: u32) {
    let mut words = to_u32s(bytes);
    decrypt_block(&mut words, key);
    for (chunk, w) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *chunk = w.to_le_bytes();
    }
}

fn to_u32s(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// Bytes from `pos` to EOF, saturating: the cap for every reservation sized from a header value.
fn avail_from(file_len: u64, pos: u64) -> usize {
    usize::try_from(file_len.saturating_sub(pos)).unwrap_or(usize::MAX)
}

impl Archive {
    /// Open an archive: find the header, then read and decrypt the hash and block tables.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path)?;
        let file_len = file.metadata()?.len();

        let archive_offset = find_header(&mut file, file_len)?;

        // The 32-byte V1 header: later versions only extend it, and every 1.12 table offset fits
        // a `u32`, so the V2 hi-block table is never needed.
        file.seek(SeekFrom::Start(archive_offset))?;
        let mut hdr = [0u8; 32];
        file.read_exact(&mut hdr)?;
        let signature = hdr.u32_at(0).ok_or(Error::NotMpq)?;
        debug_assert_eq!(signature, SIGNATURE);
        let block_size_shift = hdr.u16_at(14).ok_or(Error::NotMpq)?;
        // A raw header `u16`, capped before `512 << shift` can overflow; 1.12 data uses 3 (4 KiB
        // sectors), and 23 is already 4 GiB.
        if block_size_shift > 23 {
            return Err(Error::Corrupt(format!(
                "block size shift {block_size_shift} exceeds the sanity cap"
            )));
        }
        let sector_size = 512usize << block_size_shift;
        let hash_table_pos = hdr.u32_at(16).ok_or(Error::NotMpq)? as u64;
        let block_table_pos = hdr.u32_at(20).ok_or(Error::NotMpq)? as u64;
        let hash_table_size = hdr.u32_at(24).ok_or(Error::NotMpq)? as usize;
        let block_table_size = hdr.u32_at(28).ok_or(Error::NotMpq)? as usize;

        let hash_table = read_hash_table(
            &mut file,
            archive_offset + hash_table_pos,
            hash_table_size,
            file_len,
        )?;
        let block_table = read_block_table(
            &mut file,
            archive_offset + block_table_pos,
            block_table_size,
            file_len,
        )?;

        Ok(Archive {
            index: Arc::new(Index {
                readers: ReaderPool::new(path.clone(), file),
                path,
                file_len,
                archive_offset,
                sector_size,
                hash_table,
                block_table,
            }),
        })
    }

    /// Whether the archive holds `name`, case-insensitive with `/` and `\` alike. No I/O.
    pub fn contains(&self, name: &str) -> bool {
        self.index.find(name).is_some()
    }

    /// The uncompressed size of `name`, from the block table.
    pub fn file_size(&self, name: &str) -> Option<u32> {
        self.index.find(name).map(|b| b.file_size)
    }

    /// Whether `name` is a delete marker: a chain walker stops there instead of falling through.
    pub fn is_delete_marker(&self, name: &str) -> bool {
        self.index
            .find(name)
            .is_some_and(|b| b.flags & FLAG_DELETE_MARKER != 0)
    }

    /// The archive's path.
    pub fn path(&self) -> &Path {
        &self.index.path
    }

    /// Read and decompress a file by its internal path (`/` or `\`, case-insensitive).
    pub fn read_file(&self, name: &str) -> Result<Vec<u8>> {
        self.open_file(name)?.read_all()
    }

    /// Open a file for reading in place: its own OS handle, its sectors decompressed one at a time
    /// as they are read, so a long sound streams without the whole file read first, as the
    /// reference's FMOD streams read the archive through the file callbacks it registers
    /// (`FSOUND_File_SetCallbacks`).
    pub fn open_file(&self, name: &str) -> Result<ArchiveFile> {
        let idx = &self.index;
        let block = idx.find(name).ok_or_else(|| Error::NotFound(name.into()))?;

        if block.flags & FLAG_EXISTS == 0 {
            return Err(Error::NotFound(name.into()));
        }
        // A delete marker is not an empty file: the composite deleted this path.
        if block.flags & FLAG_DELETE_MARKER != 0 {
            return Err(Error::NotFound(name.into()));
        }
        let key = (block.flags & ENCRYPTED_MASK != 0).then(|| file_key(name, &block));

        let file_pos = idx.archive_offset + block.file_pos as u64;
        let file_size = block.file_size as usize;
        let compressed = block.flags & (FLAG_COMPRESS | FLAG_IMPLODE) != 0;
        let implode_only = block.flags & FLAG_IMPLODE != 0 && block.flags & FLAG_COMPRESS == 0;

        let avail = avail_from(idx.file_len, file_pos);

        let mut open = ArchiveFile {
            index: Arc::clone(idx),
            name: name.to_owned(),
            base: file_pos,
            size: file_size,
            sector_size: idx.sector_size,
            offsets: None,
            implode_only,
            avail,
            pos: 0,
            sector: None,
            key,
        };
        if compressed && block.flags & FLAG_SINGLE_UNIT != 0 && file_size > 0 {
            // Single unit: the whole file is one sector of `compressed_size` bytes at `file_pos`.
            open.sector_size = file_size;
            open.offsets = Some(vec![0, block.compressed_size]);
            return Ok(open);
        }
        if key.is_some() && !compressed && file_size > 0 {
            // Encrypted and stored: each sector-sized run is encrypted with its own key, so it is
            // read sector by sector, each stored verbatim; a single-unit file is one sector.
            if capped(file_size, 1, avail) < file_size {
                return Err(Error::Corrupt(format!(
                    "{name}: stored size ({file_size}) larger than the archive"
                )));
            }
            if block.flags & FLAG_SINGLE_UNIT != 0 {
                open.sector_size = file_size;
            }
            let step = open.sector_size;
            let mut offsets: Vec<u32> = (0..file_size).step_by(step).map(|o| o as u32).collect();
            offsets.push(file_size as u32);
            open.offsets = Some(offsets);
            return Ok(open);
        }
        if !compressed || file_size == 0 {
            // Stored: exactly `file_size` raw bytes, refused up front if the file cannot hold them.
            if capped(file_size, 1, avail) < file_size {
                return Err(Error::Corrupt(format!(
                    "{name}: stored size ({file_size}) larger than the archive"
                )));
            }
            return Ok(open);
        }

        // Sectored: `sector_count + 1` offsets at `file_pos`, measured from it, so the patch
        // archives' SECTOR_CRC table between them and the first sector is skipped for free.
        let sector_count = file_size.div_ceil(idx.sector_size);
        let otab_len = sector_count.checked_add(1).ok_or_else(|| {
            Error::Corrupt(format!("{name}: sector count overflow ({sector_count})"))
        })?;
        let otab_cap = capped(otab_len, 4, avail);
        if otab_cap < otab_len {
            return Err(Error::Corrupt(format!(
                "{name}: sector offset table ({otab_len} entries) larger than the archive"
            )));
        }
        let mut otab = vec![0u8; otab_cap * 4]; // == otab_len * 4, proven <= avail above
        open.index.readers.read_exact_at(file_pos, &mut otab)?;
        if let Some(key) = key {
            decrypt_bytes(&mut otab, key.wrapping_sub(1));
        }
        let offsets = otab
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                c.u32_at(0)
                    .ok_or_else(|| Error::Corrupt(format!("{name}: corrupt sector offset table")))
            })
            .collect::<Result<Vec<u32>>>()?;
        open.offsets = Some(offsets);
        Ok(open)
    }
}

/// A file opened in an archive ([`Archive::open_file`]): `Read + Seek` over its uncompressed
/// bytes, holding the one decompressed sector under the read position.
pub struct ArchiveFile {
    index: Arc<Index>,
    name: String,
    /// The file's first byte in the archive file.
    base: u64,
    /// The uncompressed size, from the block table.
    size: usize,
    sector_size: usize,
    /// The sector offset table, relative to `base`; `None` for a stored file.
    offsets: Option<Vec<u32>>,
    implode_only: bool,
    /// Bytes from `base` to the archive's end: the cap on every length read from a header.
    avail: usize,
    /// The read position in the uncompressed file.
    pos: u64,
    /// The decompressed sector under `pos`, by index.
    sector: Option<(usize, Vec<u8>)>,
    /// The file key of an encrypted file; sector `i` decrypts with it plus `i`.
    key: Option<u32>,
}

impl ArchiveFile {
    /// The uncompressed size.
    pub fn size(&self) -> u64 {
        self.size as u64
    }

    /// The whole file from its start: a sectored file's compressed run is read in one call and
    /// each sector inflated straight into its share of the output.
    fn read_all(self) -> Result<Vec<u8>> {
        if self.offsets.is_none() {
            let mut out = vec![0u8; self.size]; // proven <= avail by `open_file`
            self.index.readers.read_exact_at(self.base, &mut out)?;
            return Ok(out);
        }
        let sector_count = self.size.div_ceil(self.sector_size);
        let (first, last) = self.compressed_range(0, sector_count)?;
        let mut run = vec![0u8; (last - first) as usize]; // proven <= avail by `compressed_range`
        self.index
            .readers
            .read_exact_at(self.base + first, &mut run)?;

        let mut out = Vec::with_capacity(capped(self.size, 1, self.avail));
        for i in 0..sector_count {
            let (start, end) = self.compressed_range(i, i + 1)?;
            let raw = &mut run[(start - first) as usize..(end - first) as usize];
            if let Some(key) = self.key {
                decrypt_bytes(raw, key.wrapping_add(i as u32));
            }
            let at = out.len();
            out.resize(at + self.sector_want(i), 0);
            inflate_sector(raw, &mut out[at..], self.implode_only, i, &self.name)?;
        }
        Ok(out)
    }

    /// Sector `i`'s share of the file: the sector size, or the remainder for the last.
    fn sector_want(&self, i: usize) -> usize {
        (self.size - i * self.sector_size).min(self.sector_size)
    }

    /// The compressed bytes of sectors `from..to`, from `base`: `from`'s start to `to`'s, each
    /// sector inside the span checked in order and the whole held by the archive.
    fn compressed_range(&self, from: usize, to: usize) -> Result<(u64, u64)> {
        let name = &self.name;
        let offsets = self.offsets.as_deref().unwrap_or_default();
        let Some(span) = offsets.get(from..=to) else {
            return Err(Error::Corrupt(format!(
                "{name}: sector {} past the offset table",
                to - 1
            )));
        };
        if let Some(i) = span.windows(2).position(|w| w[1] < w[0]) {
            let i = from + i;
            return Err(Error::Decompress(format!(
                "{name}: sector {i} offsets reversed"
            )));
        }
        let (start, end) = (u64::from(span[0]), u64::from(span[span.len() - 1]));
        let comp_len = (end - start) as usize;
        if capped(comp_len, 1, self.avail) < comp_len {
            return Err(Error::Corrupt(format!(
                "{name}: sector {} length ({comp_len}) larger than the archive",
                to - 1
            )));
        }
        Ok((start, end))
    }

    /// Sector `i` of a sectored file, read and decompressed to exactly its share of the file.
    fn decode_sector(&mut self, i: usize) -> Result<Vec<u8>> {
        let (start, end) = self.compressed_range(i, i + 1)?;
        let mut raw = vec![0u8; (end - start) as usize]; // proven <= avail above
        self.index
            .readers
            .read_exact_at(self.base + start, &mut raw)?;
        if let Some(key) = self.key {
            decrypt_bytes(&mut raw, key.wrapping_add(i as u32));
        }
        let mut out = vec![0u8; self.sector_want(i)];
        inflate_sector(&raw, &mut out, self.implode_only, i, &self.name)?;
        Ok(out)
    }

    /// Stored bytes at `pos` into `buf`, straight from the archive file.
    fn read_stored(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n = buf.len().min(self.size - self.pos as usize);
        self.index
            .readers
            .read_exact_at(self.base + self.pos, &mut buf[..n])?;
        Ok(n)
    }

    /// Sectored bytes at `pos` into `buf`, from the sector under it, decompressed on first touch.
    fn read_sectored(&mut self, buf: &mut [u8]) -> Result<usize> {
        let i = self.pos as usize / self.sector_size;
        if self.sector.as_ref().is_none_or(|(at, _)| *at != i) {
            let bytes = self.decode_sector(i)?;
            self.sector = Some((i, bytes));
        }
        let sector = self
            .sector
            .as_ref()
            .map(|(_, b)| b.as_slice())
            .unwrap_or_default();
        let off = self.pos as usize - i * self.sector_size;
        let n = buf.len().min(sector.len() - off);
        buf[..n].copy_from_slice(&sector[off..off + n]);
        Ok(n)
    }
}

impl Read for ArchiveFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.size as u64 {
            return Ok(0);
        }
        let n = if self.offsets.is_some() {
            self.read_sectored(buf)
        } else {
            self.read_stored(buf)
        }
        .map_err(|e| match e {
            Error::Io(e) => e,
            other => io::Error::other(other),
        })?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for ArchiveFile {
    /// Moves the read position only; the sector under it is read by the next `read`. A position
    /// past the end reads as EOF.
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => (self.size as u64).checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        }
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{}: seek before the start", self.name),
            )
        })?;
        self.pos = pos;
        Ok(pos)
    }
}

impl Index {
    /// Locate a file's block entry via the hash table (Blizzard's open-addressed probe).
    fn find(&self, name: &str) -> Option<BlockEntry> {
        let len = self.hash_table.len();
        if len == 0 {
            return None;
        }
        let mask = (len - 1) as u32;
        let start = (hash_string(name, hash_type::TABLE_OFFSET) & mask) as usize;
        let want_a = hash_string(name, hash_type::NAME_A);
        let want_b = hash_string(name, hash_type::NAME_B);
        for i in 0..len {
            let e = &self.hash_table[(start + i) % len];
            if e.block_index == HASH_EMPTY {
                return None; // never-used slot ends the chain
            }
            if e.block_index == HASH_DELETED {
                continue;
            }
            if e.name_a == want_a && e.name_b == want_b {
                return self.block_table.get(e.block_index as usize).copied();
            }
        }
        None
    }
}

/// The `MPQ\x1A` header's offset: the first 512-aligned match, or where a `MPQ\x1B` user-data
/// header points.
fn find_header(file: &mut File, file_len: u64) -> Result<u64> {
    let mut off = 0u64;
    while off + 4 <= file_len {
        file.seek(SeekFrom::Start(off))?;
        let mut sig = [0u8; 4];
        if file.read_exact(&mut sig).is_err() {
            break;
        }
        match u32::from_le_bytes(sig) {
            SIGNATURE => return Ok(off),
            USERDATA_SIGNATURE => {
                // User-data header: u32 sig, u32 user_data_size, u32 header_offset from here.
                let mut rest = [0u8; 8];
                file.read_exact(&mut rest)?;
                let header_offset = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]) as u64;
                return Ok(off + header_offset);
            }
            _ => {}
        }
        off += 512;
    }
    Err(Error::NotMpq)
}

fn read_hash_table(
    file: &mut File,
    pos: u64,
    count: usize,
    file_len: u64,
) -> Result<Vec<HashEntry>> {
    // A `count` the file cannot hold is refused before the loop indexes past a short `words`.
    let avail = avail_from(file_len, pos);
    let cap = capped(count, 16, avail);
    if cap < count {
        return Err(Error::Corrupt(format!(
            "hash table: header claims {count} entries, only room for {cap} in the archive"
        )));
    }
    let mut bytes = vec![0u8; cap * 16]; // == count * 16, proven <= avail above
    file.seek(SeekFrom::Start(pos))?;
    file.read_exact(&mut bytes)?;
    let mut words = to_u32s(&bytes);
    decrypt_block(&mut words, hash_string("(hash table)", hash_type::FILE_KEY));
    Ok((0..count)
        .map(|i| {
            let o = i * 4;
            HashEntry {
                name_a: words[o],
                name_b: words[o + 1],
                // words[o + 2] is locale and platform, unread: 1.12.1 data is locale-neutral.
                block_index: words[o + 3],
            }
        })
        .collect())
}

fn read_block_table(
    file: &mut File,
    pos: u64,
    count: usize,
    file_len: u64,
) -> Result<Vec<BlockEntry>> {
    // A `count` the file cannot hold is refused, as in `read_hash_table`.
    let avail = avail_from(file_len, pos);
    let cap = capped(count, 16, avail);
    if cap < count {
        return Err(Error::Corrupt(format!(
            "block table: header claims {count} entries, only room for {cap} in the archive"
        )));
    }
    let mut bytes = vec![0u8; cap * 16]; // == count * 16, proven <= avail above
    file.seek(SeekFrom::Start(pos))?;
    file.read_exact(&mut bytes)?;
    let mut words = to_u32s(&bytes);
    decrypt_block(
        &mut words,
        hash_string("(block table)", hash_type::FILE_KEY),
    );
    Ok((0..count)
        .map(|i| {
            let o = i * 4;
            BlockEntry {
                file_pos: words[o],
                compressed_size: words[o + 1],
                file_size: words[o + 2],
                flags: words[o + 3],
            }
        })
        .collect())
}

/// Sector `i`'s compressed bytes `raw` into `out`, which is exactly its share of the file. One
/// that inflates short is refused, since every later byte would shift into the gap.
fn inflate_sector(
    raw: &[u8],
    out: &mut [u8],
    implode_only: bool,
    i: usize,
    name: &str,
) -> Result<()> {
    let want = out.len();
    if raw.is_empty() {
        return Err(Error::Corrupt(format!("{name}: sector {i} is empty")));
    }
    let n = if raw.len() >= want {
        // A sector that would not shrink is stored verbatim.
        out.copy_from_slice(&raw[..want]);
        want
    } else if implode_only {
        // IMPLODE sectors carry no method byte; 1.12.1 data has none.
        decompress(0x08, raw, out, name)?
    } else {
        // COMPRESS: the leading byte is the codec mask, the rest the payload.
        decompress(raw[0], &raw[1..], out, name)?
    };
    // `decompress` stops at `out`'s end, so only a short sector is left to refuse.
    if n != want {
        return Err(Error::Decompress(format!(
            "{name}: sector {i} inflates to {n} bytes, not {want}"
        )));
    }
    Ok(())
}

/// Decompress one sector by its codec mask into `out`, returning the bytes written; 3.3.5a data
/// uses zlib, and bzip2 on some single-unit files. Bounded by `out`: a sector inflating past
/// its slot stops there.
fn decompress(method: u8, data: &[u8], out: &mut [u8], name: &str) -> Result<usize> {
    match method {
        0x02 => {
            // One call over the whole sector; `BufError` is a full `out` or a cut stream.
            use zlib_rs::{decompress_slice, InflateConfig, ReturnCode};
            match decompress_slice(out, data, InflateConfig::default()) {
                (done, ReturnCode::Ok | ReturnCode::BufError) => Ok(done.len()),
                (_, rc) => Err(Error::Decompress(format!("{name}: zlib: {rc:?}"))),
            }
        }
        0x10 => {
            let mut z = bzip2::read::BzDecoder::new(data);
            let mut n = 0;
            while n < out.len() {
                match z.read(&mut out[n..]) {
                    Ok(0) => break,
                    Ok(k) => n += k,
                    Err(e) => return Err(Error::Decompress(format!("{name}: bzip2: {e}"))),
                }
            }
            Ok(n)
        }
        other => Err(Error::Unsupported(format!(
            "{name}: sector codec 0x{other:02X} not yet implemented"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A unique temp path (pid and a counter), so parallel tests never collide.
    fn temp_path(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "benilla_mpq_test_{}_{}_{}.mpq",
            std::process::id(),
            n,
            tag
        ))
    }

    /// A minimal 32-byte V1 MPQ header, unused fields zeroed.
    fn header(
        block_size_shift: u16,
        hash_table_pos: u32,
        block_table_pos: u32,
        hash_table_size: u32,
        block_table_size: u32,
    ) -> [u8; 32] {
        let mut h = [0u8; 32];
        h[0..4].copy_from_slice(&SIGNATURE.to_le_bytes());
        h[14..16].copy_from_slice(&block_size_shift.to_le_bytes());
        h[16..20].copy_from_slice(&hash_table_pos.to_le_bytes());
        h[20..24].copy_from_slice(&block_table_pos.to_le_bytes());
        h[24..28].copy_from_slice(&hash_table_size.to_le_bytes());
        h[28..32].copy_from_slice(&block_table_size.to_le_bytes());
        h
    }

    /// `Archive::open` over `bytes` in a temp file, removed whatever the outcome.
    fn open_temp(tag: &str, bytes: &[u8]) -> Result<Archive> {
        let path = temp_path(tag);
        std::fs::write(&path, bytes).expect("write temp archive");
        let result = Archive::open(&path);
        let _ = std::fs::remove_file(&path);
        result
    }

    #[test]
    fn open_rejects_hash_table_count_bigger_than_the_file() {
        // u32::MAX hash-table entries in a 40-byte file, ~68 GiB if the reservation were uncapped.
        let hdr = header(0, 32, 32, u32::MAX, 0);
        let mut bytes = hdr.to_vec();
        bytes.extend_from_slice(&[0u8; 8]); // pad past the header so `pos` (32) is in-bounds
        match open_temp("hash_overflow", &bytes) {
            Err(Error::Corrupt(_)) => {}
            Ok(_) => panic!("expected Error::Corrupt, got Ok(_)"),
            Err(other) => panic!("expected Error::Corrupt, got {other:?}"),
        }
    }

    #[test]
    fn open_rejects_block_table_count_bigger_than_the_file() {
        let hdr = header(0, 32, 32, 0, u32::MAX);
        let mut bytes = hdr.to_vec();
        bytes.extend_from_slice(&[0u8; 8]);
        match open_temp("block_overflow", &bytes) {
            Err(Error::Corrupt(_)) => {}
            Ok(_) => panic!("expected Error::Corrupt, got Ok(_)"),
            Err(other) => panic!("expected Error::Corrupt, got {other:?}"),
        }
    }

    #[test]
    fn open_accepts_a_valid_archive_with_empty_tables() {
        // Zero-entry tables pointing exactly at EOF: the boundary the cap must not reject.
        let hdr = header(0, 32, 32, 0, 0);
        let archive =
            open_temp("empty_tables", &hdr).expect("a well-formed empty-table archive must open");
        assert!(!archive.contains("anything"));
        assert_eq!(archive.file_size("anything"), None);
    }

    /// Like [`open_temp`], but the file stays for `read_file`, which reopens it by path.
    fn open_temp_kept(tag: &str, bytes: &[u8]) -> (Archive, PathBuf) {
        let path = temp_path(tag);
        std::fs::write(&path, bytes).expect("write temp archive");
        let archive = Archive::open(&path).expect("open temp archive");
        (archive, path)
    }

    /// A minimal V1 archive holding one stored entry, its tables encrypted with the real keys.
    fn archive_with_one_entry(name: &str, flags: u32, data: &[u8]) -> Vec<u8> {
        archive_with_one_block(name, flags, data, data.len() as u32)
    }

    /// [`archive_with_one_entry`] with `file_size` set apart from the data: a lying block table.
    fn archive_with_one_block(name: &str, flags: u32, data: &[u8], file_size: u32) -> Vec<u8> {
        use crypto::{encrypt_block, hash_type};
        const HASH_SLOTS: u32 = 4; // a power of two: the reader masks with len - 1
        let hash_pos = 32u32;
        let block_pos = hash_pos + HASH_SLOTS * 16;
        let data_pos = block_pos + 16; // one 16-byte block entry

        // Hash table (plaintext): every slot empty (0xFFFFFFFF) except our name's home slot.
        let mut hash = vec![0xFFFF_FFFFu32; HASH_SLOTS as usize * 4];
        let slot = (hash_string(name, hash_type::TABLE_OFFSET) & (HASH_SLOTS - 1)) as usize;
        hash[slot * 4] = hash_string(name, hash_type::NAME_A);
        hash[slot * 4 + 1] = hash_string(name, hash_type::NAME_B);
        hash[slot * 4 + 2] = 0; // locale | platform
        hash[slot * 4 + 3] = 0; // block index 0
        encrypt_block(&mut hash, hash_string("(hash table)", hash_type::FILE_KEY));

        // Block table (plaintext): one entry pointing at the trailing data.
        let mut block = vec![data_pos, data.len() as u32, file_size, flags];
        encrypt_block(
            &mut block,
            hash_string("(block table)", hash_type::FILE_KEY),
        );

        let mut bytes = header(0, hash_pos, block_pos, HASH_SLOTS, 1).to_vec();
        for w in hash.into_iter().chain(block) {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        bytes.extend_from_slice(data);
        bytes
    }

    /// `bytes` encrypted as [`decrypt_bytes`] decrypts them.
    fn encrypt_bytes(bytes: &mut [u8], key: u32) {
        let mut words = to_u32s(bytes);
        crypto::encrypt_block(&mut words, key);
        for (chunk, w) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *chunk = w.to_le_bytes();
        }
    }

    /// Where [`archive_with_one_block`] puts the file's data, its block-table `file_pos`.
    const ONE_ENTRY_DATA_POS: u32 = 32 + 4 * 16 + 16;

    /// The key [`file_key`] derives for `name` under `flags`, at [`ONE_ENTRY_DATA_POS`].
    fn key_for(name: &str, flags: u32, file_size: u32) -> u32 {
        file_key(
            name,
            &BlockEntry {
                file_pos: ONE_ENTRY_DATA_POS,
                compressed_size: 0,
                file_size,
                flags,
            },
        )
    }

    /// A stored encrypted file decrypts sector by sector, its key from its base name alone.
    #[test]
    fn a_stored_encrypted_file_decrypts_by_sector() {
        let plain: Vec<u8> = (0..1301u32).map(|i| (i * 7 % 253) as u8).collect();
        let name = "DBFilesClient\\ZoneMusic.dbc";
        let flags = FLAG_EXISTS | FLAG_ENCRYPTED;
        let key = key_for(name, flags, plain.len() as u32);
        assert_eq!(key, hash_string("ZoneMusic.dbc", hash_type::FILE_KEY));
        let mut data = plain.clone();
        for (i, chunk) in data.chunks_mut(512).enumerate() {
            encrypt_bytes(chunk, key.wrapping_add(i as u32));
        }
        let (arc, path) = open_temp_kept("enc_stored", &archive_with_one_entry(name, flags, &data));
        assert_eq!(arc.read_file(name).unwrap(), plain);
        let mut f = arc.open_file(name).unwrap();
        f.seek(SeekFrom::Start(700)).unwrap();
        let mut tail = Vec::new();
        f.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, plain[700..]);
        let _ = std::fs::remove_file(&path);
    }

    /// Any flag of `0xf0000` keys a file (`0x460b80`), not only `0x10000`.
    #[test]
    fn any_flag_of_the_encryption_nibble_decrypts() {
        let plain: Vec<u8> = (0..600u32).map(|i| (i * 11 % 251) as u8).collect();
        let name = "DBFilesClient\\SoundEntries.dbc";
        let flags = FLAG_EXISTS | 0x0004_0000;
        let key = key_for(name, flags, plain.len() as u32);
        let mut data = plain.clone();
        for (i, chunk) in data.chunks_mut(512).enumerate() {
            encrypt_bytes(chunk, key.wrapping_add(i as u32));
        }
        let (arc, path) = open_temp_kept("enc_nibble", &archive_with_one_entry(name, flags, &data));
        assert_eq!(arc.read_file(name).unwrap(), plain);
        let _ = std::fs::remove_file(&path);
    }

    /// A sectored COMPRESS file under FIX_KEY: the offset table decrypts with the key less one and
    /// each sector with the key plus its index, before it inflates.
    #[test]
    fn a_sectored_encrypted_file_with_fix_key_inflates() {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        let plain: Vec<u8> = (0..1500u32).map(|i| (i % 13) as u8).collect();
        let name = "DBFilesClient\\SoundEntries.dbc";
        let flags = FLAG_EXISTS | FLAG_COMPRESS | FLAG_ENCRYPTED | FLAG_FIX_KEY;
        let key = key_for(name, flags, plain.len() as u32);
        assert_eq!(
            key,
            hash_string("SoundEntries.dbc", hash_type::FILE_KEY).wrapping_add(ONE_ENTRY_DATA_POS)
                ^ plain.len() as u32
        );
        let sectors: Vec<Vec<u8>> = plain
            .chunks(512)
            .map(|c| {
                let mut e = ZlibEncoder::new(vec![0x02u8], Compression::default());
                e.write_all(c).unwrap();
                e.finish().unwrap()
            })
            .collect();
        let mut offsets = vec![(sectors.len() as u32 + 1) * 4];
        for s in &sectors {
            offsets.push(offsets.last().unwrap() + s.len() as u32);
        }
        let mut otab: Vec<u8> = offsets.iter().flat_map(|o| o.to_le_bytes()).collect();
        encrypt_bytes(&mut otab, key.wrapping_sub(1));
        let mut data = otab;
        for (i, mut s) in sectors.into_iter().enumerate() {
            encrypt_bytes(&mut s, key.wrapping_add(i as u32));
            data.extend_from_slice(&s);
        }
        let (arc, path) = open_temp_kept(
            "enc_sectored",
            &archive_with_one_block(name, flags, &data, plain.len() as u32),
        );
        assert_eq!(arc.read_file(name).unwrap(), plain);
        let mut f = arc.open_file(name).unwrap();
        f.seek(SeekFrom::Start(1100)).unwrap();
        let mut tail = Vec::new();
        f.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, plain[1100..]);
        let _ = std::fs::remove_file(&path);
    }

    /// A single-unit COMPRESS file that is encrypted: its one sector decrypts with the key itself.
    #[test]
    fn a_single_unit_encrypted_file_inflates() {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        let plain: Vec<u8> = (0..900u32).map(|i| (i % 17) as u8).collect();
        let name = "Sound\\a.wav";
        let flags = FLAG_EXISTS | FLAG_COMPRESS | FLAG_SINGLE_UNIT | FLAG_ENCRYPTED;
        let mut e = ZlibEncoder::new(vec![0x02u8], Compression::default());
        e.write_all(&plain).unwrap();
        let mut unit = e.finish().unwrap();
        encrypt_bytes(&mut unit, key_for(name, flags, plain.len() as u32));
        let (arc, path) = open_temp_kept(
            "enc_single",
            &archive_with_one_block(name, flags, &unit, plain.len() as u32),
        );
        assert_eq!(arc.read_file(name).unwrap(), plain);
        let _ = std::fs::remove_file(&path);
    }

    /// A single-unit COMPRESS file: one codec byte and one zlib stream for the whole file, no offset
    /// table, larger than a sector so the sectored path would misread it.
    #[test]
    fn a_single_unit_file_inflates_whole_and_streams() {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        let plain: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        let mut e = ZlibEncoder::new(vec![0x02u8], Compression::default());
        e.write_all(&plain).unwrap();
        let unit = e.finish().unwrap();
        assert!(unit.len() < plain.len());
        let name = "TILESET\\a.blp";
        let flags = FLAG_EXISTS | FLAG_COMPRESS | FLAG_SINGLE_UNIT;
        let (arc, path) = open_temp_kept(
            "single_unit",
            &archive_with_one_block(name, flags, &unit, plain.len() as u32),
        );
        assert_eq!(arc.read_file(name).unwrap(), plain);
        // The stream reads the same bytes from a mid-file seek.
        let mut f = arc.open_file(name).unwrap();
        f.seek(SeekFrom::Start(1500)).unwrap();
        let mut tail = Vec::new();
        f.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, plain[1500..]);
        let _ = std::fs::remove_file(&path);
    }

    /// A BZIP2 (0x10) single-unit file, the codec lichking.MPQ uses on some of them.
    #[test]
    fn a_bzip2_unit_decompresses() {
        use std::io::Write;
        let plain: Vec<u8> = (0..3000u32).map(|i| (i % 97) as u8).collect();
        let mut e = bzip2::write::BzEncoder::new(vec![0x10u8], bzip2::Compression::default());
        e.write_all(&plain).unwrap();
        let unit = e.finish().unwrap();
        assert!(unit.len() < plain.len());
        let name = "World\\a.skin";
        let flags = FLAG_EXISTS | FLAG_COMPRESS | FLAG_SINGLE_UNIT;
        let (arc, path) = open_temp_kept(
            "bzip2_unit",
            &archive_with_one_block(name, flags, &unit, plain.len() as u32),
        );
        assert_eq!(arc.read_file(name).unwrap(), plain);
        let _ = std::fs::remove_file(&path);
    }

    /// The control for the delete-marker test: the same builder's plain entry reads back.
    #[test]
    fn stored_entry_reads_its_bytes() {
        let (arc, path) = open_temp_kept(
            "stored",
            &archive_with_one_entry("Interface\\a.txt", FLAG_EXISTS, b"hello"),
        );
        assert!(arc.contains("Interface\\a.txt"));
        assert!(!arc.is_delete_marker("Interface\\a.txt"));
        assert_eq!(arc.read_file("Interface\\a.txt").unwrap(), b"hello");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn delete_marker_is_not_a_readable_empty_file() {
        let name = "Interface\\FrameXML\\ClassTrainerFrame.xml";
        let (arc, path) = open_temp_kept(
            "delete_marker",
            &archive_with_one_entry(name, FLAG_EXISTS | FLAG_DELETE_MARKER, &[]),
        );
        assert!(arc.contains(name), "the hash entry exists");
        assert!(arc.is_delete_marker(name), "flagged as a tombstone");
        // The backing file exists, so NotFound here is the delete-marker guard.
        match arc.read_file(name) {
            Err(Error::NotFound(_)) => {}
            other => panic!("expected NotFound for a tombstone, got {other:?}"),
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn avail_from_never_underflows_when_pos_exceeds_file_len() {
        assert_eq!(avail_from(10, 100), 0);
        assert_eq!(avail_from(100, 10), 90);
        assert_eq!(avail_from(0, 0), 0);
    }

    /// Two equal consecutive offsets name a zero-length sector, with no codec byte to read.
    #[test]
    fn an_empty_sector_is_refused_not_indexed() {
        // One 8-byte file, one sector: offsets [8, 8].
        let mut data = Vec::new();
        data.extend_from_slice(&8u32.to_le_bytes());
        data.extend_from_slice(&8u32.to_le_bytes());
        let (arc, path) = open_temp_kept(
            "empty_sector",
            &archive_with_one_entry("a.bin", FLAG_EXISTS | FLAG_COMPRESS, &data),
        );
        match arc.read_file("a.bin") {
            Err(Error::Corrupt(_)) => {}
            other => panic!("expected Error::Corrupt for an empty sector, got {other:?}"),
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_over_inflating_sector_cannot_run_the_output_past_file_size() {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        // A COMPRESS sector as stored: the 0x02 (zlib) codec byte, then the stream.
        let zlib = |raw: &[u8]| {
            let mut e = ZlibEncoder::new(vec![0x02u8], Compression::default());
            e.write_all(raw).unwrap();
            e.finish().unwrap()
        };
        // 612 bytes: a full 512-byte sector (shift 0) and a 100-byte tail; sector 0 inflates to
        // 1000 bytes, twice its slot.
        let s0 = zlib(&[0u8; 1000]);
        let s1 = zlib(&[7u8; 100]);
        let otab_len = 12u32;
        let mut data = Vec::new();
        data.extend_from_slice(&otab_len.to_le_bytes());
        data.extend_from_slice(&(otab_len + s0.len() as u32).to_le_bytes());
        data.extend_from_slice(&(otab_len + (s0.len() + s1.len()) as u32).to_le_bytes());
        data.extend_from_slice(&s0);
        data.extend_from_slice(&s1);
        let (arc, path) = open_temp_kept(
            "over_inflate",
            &archive_with_one_block("a.bin", FLAG_EXISTS | FLAG_COMPRESS, &data, 612),
        );
        let out = arc
            .read_file("a.bin")
            .expect("a bounded inflate reads cleanly");
        assert_eq!(out.len(), 612);
        assert!(out[..512].iter().all(|&b| b == 0));
        assert!(out[512..].iter().all(|&b| b == 7));
        let _ = std::fs::remove_file(&path);
    }

    /// `Corrupt`, not the read's `Io`, pins that the guard fires before the buffer is sized.
    #[test]
    fn a_stored_size_larger_than_the_archive_is_refused_before_allocating() {
        let (arc, path) = open_temp_kept(
            "stored_overflow",
            &archive_with_one_block("a.txt", FLAG_EXISTS, b"hello", u32::MAX),
        );
        match arc.read_file("a.txt") {
            Err(Error::Corrupt(_)) => {}
            other => panic!("expected Error::Corrupt for a lying stored size, got {other:?}"),
        }
        let _ = std::fs::remove_file(&path);
    }

    /// A sectored COMPRESS file as stored, 512-byte sectors (shift 0): a zlib sector where it
    /// shrinks, the raw bytes where it would not, as the archive writer leaves them.
    fn sectored(plain: &[u8]) -> Vec<u8> {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;
        let sectors: Vec<Vec<u8>> = plain
            .chunks(512)
            .map(|raw| {
                let mut e = ZlibEncoder::new(vec![0x02u8], Compression::default());
                e.write_all(raw).unwrap();
                let z = e.finish().unwrap();
                if z.len() < raw.len() {
                    z
                } else {
                    raw.to_vec()
                }
            })
            .collect();
        let mut at = (sectors.len() as u32 + 1) * 4;
        let mut out = at.to_le_bytes().to_vec();
        for s in &sectors {
            at += s.len() as u32;
            out.extend_from_slice(&at.to_le_bytes());
        }
        for s in &sectors {
            out.extend_from_slice(s);
        }
        out
    }

    /// Three sectors: a compressible run, an incompressible one stored verbatim, and a short tail.
    fn three_sector_plain() -> Vec<u8> {
        let mut rng = 0x1234_5678u32;
        (0..1300u32)
            .map(|i| match i {
                0..512 => (i / 7) as u8,
                512..1024 => {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    rng as u8
                }
                _ => (i % 3) as u8,
            })
            .collect()
    }

    #[test]
    fn an_open_file_reads_what_read_file_reads_from_any_position() {
        let plain = three_sector_plain();
        let stored = sectored(&plain);
        let (arc, path) = open_temp_kept(
            "open_file",
            &archive_with_one_block(
                "Sound\\bed.wav",
                FLAG_EXISTS | FLAG_COMPRESS,
                &stored,
                plain.len() as u32,
            ),
        );
        assert_eq!(arc.read_file("Sound\\bed.wav").unwrap(), plain);

        let mut f = arc.open_file("Sound\\bed.wav").unwrap();
        assert_eq!(f.size(), plain.len() as u64);
        let mut all = Vec::new();
        f.read_to_end(&mut all).unwrap();
        assert_eq!(all, plain, "a sequential read is the whole file");

        // Reads straddling each sector boundary, backwards and forwards.
        for (at, len) in [
            (1000, 100),
            (500, 30),
            (0, 1300),
            (1290, 64),
            (511, 2),
            (1023, 1),
        ] {
            f.seek(SeekFrom::Start(at)).unwrap();
            let mut got = vec![0u8; len];
            let n = {
                let mut n = 0;
                while n < len {
                    match f.read(&mut got[n..]).unwrap() {
                        0 => break,
                        k => n += k,
                    }
                }
                n
            };
            let end = (at as usize + len).min(plain.len());
            assert_eq!(&got[..n], &plain[at as usize..end], "read {len} at {at}");
        }

        assert_eq!(f.seek(SeekFrom::End(-4)).unwrap(), 1296);
        assert_eq!(f.seek(SeekFrom::Current(10)).unwrap(), 1306);
        assert_eq!(
            f.read(&mut [0u8; 8]).unwrap(),
            0,
            "past the end reads as EOF"
        );
        assert!(
            f.seek(SeekFrom::Current(-2000)).is_err(),
            "before the start"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_open_stored_file_reads_in_place() {
        let (arc, path) = open_temp_kept(
            "open_stored",
            &archive_with_one_entry("a.txt", FLAG_EXISTS, b"hello world"),
        );
        let mut f = arc.open_file("a.txt").unwrap();
        f.seek(SeekFrom::Start(6)).unwrap();
        let mut got = String::new();
        f.read_to_string(&mut got).unwrap();
        assert_eq!(got, "world");
        let _ = std::fs::remove_file(&path);
    }

    /// A sector that inflates short would shift every later byte into the gap: a whole read and
    /// a stream both refuse it.
    #[test]
    fn a_sector_that_inflates_short_is_refused() {
        let plain = three_sector_plain();
        // Sector 0 claims 512 bytes but its stream holds 500.
        let mut short = plain.clone();
        short.drain(500..512);
        let mut stored = sectored(&short[..500]);
        let tail = sectored(&plain[512..]);
        // Splice: sector 0 from the short build, sectors 1 and 2 from the full one.
        let (s0_start, s0_end) = (u32_at(&stored, 0), u32_at(&stored, 4));
        let s0 = stored[s0_start as usize..s0_end as usize].to_vec();
        let (t0, t1, t2) = (u32_at(&tail, 0), u32_at(&tail, 4), u32_at(&tail, 8));
        stored = Vec::new();
        let base = 16u32;
        for off in [
            base,
            base + s0.len() as u32,
            base + s0.len() as u32 + (t1 - t0),
            base + s0.len() as u32 + (t2 - t0),
        ] {
            stored.extend_from_slice(&off.to_le_bytes());
        }
        stored.extend_from_slice(&s0);
        stored.extend_from_slice(&tail[t0 as usize..]);
        let (arc, path) = open_temp_kept(
            "short_sector",
            &archive_with_one_block(
                "a.bin",
                FLAG_EXISTS | FLAG_COMPRESS,
                &stored,
                plain.len() as u32,
            ),
        );
        match arc.read_file("a.bin") {
            Err(Error::Decompress(e)) => {
                assert!(e.contains("sector 0 inflates to 500 bytes, not 512"), "{e}")
            }
            other => panic!("expected Error::Decompress for a short sector, got {other:?}"),
        }
        let mut f = arc.open_file("a.bin").unwrap();
        let err = f.read(&mut [0u8; 16]).unwrap_err().to_string();
        assert!(
            err.contains("sector 0 inflates to 500 bytes, not 512"),
            "{err}"
        );
        let _ = std::fs::remove_file(&path);
    }

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }
}
