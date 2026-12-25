//! Installed programs in a code store that the tests can cut and damage.
use super::{
    recovery::{UpgradeDisk, mount},
    *,
};
use crate::code_store::ImageIndex;
#[cfg(feature = "prepare-webassembly-with-wamr")]
use crate::code_store::{Image, Limits};
use alloc::vec;
use core::cell::Cell;
#[cfg(feature = "prepare-webassembly-with-wamr")]
use core::cell::RefCell;
use portable_atomic::AtomicU32;
use xila::{
    code_store::{Backend, Digest, Error, Layout, Store},
    little_fs, virtual_file_system,
};

#[cfg(feature = "stored-native-programs")]
mod native;
#[cfg(feature = "prepare-webassembly-with-wamr")]
mod webassembly;

const ARCHIVE: &str = "/temporary/image.xpk";
const INSTALL: &[&str] = &["install", ARCHIVE, "--public-key", KEY_PATH];
const UPGRADE: &[&str] = &["upgrade", ARCHIVE, "--public-key", KEY_PATH];
const REMOVE: &[&str] = &["remove", NAME];
const RECOVER: &[&str] = &["recover"];
const BLOCK: u32 = 4096;
/// The position of the store in the recorded writes, behind the disk.
const FLASH: Size = 1 << 24;

/// The start of an extent that the installer must not read.
static UNREAD: AtomicU32 = AtomicU32::new(u32::MAX);

fn digest(bytes: &[u8]) -> Digest {
    let mut hasher = Sha256Verifier::new();
    hasher.update(bytes).unwrap();
    Digest::decode(1, &hasher.finalize().unwrap()).unwrap()
}

/// NOR flash that records its writes together with those of the disk.
struct Flash {
    disk: Option<&'static UpgradeDisk>,
    /// Aligned as a block, because the images run at their address here.
    bytes: &'static mut [u8],
}

impl Flash {
    fn record(&mut self, offset: u32, bytes: &[u8]) {
        self.bytes[offset as usize..][..bytes.len()].copy_from_slice(bytes);
        if let Some(disk) = self.disk
            && let Some(writes) = disk.recorded.lock().unwrap().as_mut()
        {
            writes.push((FLASH + Size::from(offset), bytes.to_vec()));
        }
    }
}

impl Backend for Flash {
    fn erase_size(&self) -> u32 {
        BLOCK
    }
    fn program_size(&self) -> u32 {
        16
    }
    fn erase(&mut self, offset: u32) -> Result<(), Error> {
        self.record(offset, &[0xff; BLOCK as usize]);
        Ok(())
    }
    fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Error> {
        let erased = self.mapped(offset, bytes.len() as u32)?;
        assert!(erased.iter().all(|byte| *byte == 0xff));
        self.record(offset, bytes);
        Ok(())
    }
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Error> {
        bytes.copy_from_slice(self.mapped(offset, bytes.len() as u32)?);
        Ok(())
    }
    fn mapped(&self, offset: u32, length: u32) -> Result<&[u8], Error> {
        let unread = UNREAD.load(Ordering::Relaxed);
        assert!(!(offset..offset + length).contains(&unread));
        Ok(&self.bytes[offset as usize..][..length as usize])
    }
    fn execution_address(&self, offset: u32) -> Result<usize, Error> {
        Ok(self.bytes.as_ptr().addr() + offset as usize)
    }
}

pub(super) struct Index {
    store: &'static Store<'static>,
    is_open: Cell<bool>,
    /// The generation, the original digest and the stored digest.
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    selected: RefCell<Vec<(u32, Digest, Digest)>>,
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    limits: Cell<Limits>,
}

impl ImageIndex for Index {
    fn store(&self) -> Option<&'static Store<'static>> {
        self.is_open.get().then_some(self.store)
    }

    #[cfg(feature = "prepare-webassembly-with-wamr")]
    fn clear(&self) {
        self.selected.borrow_mut().clear();
    }

    #[cfg(feature = "prepare-webassembly-with-wamr")]
    fn select(&self, image: Image<'_>) {
        assert!([NAME, webassembly::OTHER].contains(&image.package));
        assert_eq!(image.path, webassembly::PROGRAM_PATH);
        let selection = (image.generation, image.original, image.stored);
        self.selected.borrow_mut().push(selection);
    }

    #[cfg(feature = "prepare-webassembly-with-wamr")]
    fn limits(&self) -> Limits {
        self.limits.get()
    }
}

impl Index {
    fn open(disk: Option<&'static UpgradeDisk>, bytes: &[u8]) -> &'static Self {
        let space = vec![0; bytes.len() + BLOCK as usize].leak();
        let start = space.as_ptr().align_offset(BLOCK as usize);
        let space = &mut space[start..][..bytes.len()];
        space.copy_from_slice(bytes);
        let layout = Layout {
            identifier: 9,
            start: 0,
            end: bytes.len() as u32,
        };
        let flash = Box::leak(Box::new(Flash { disk, bytes: space }));
        Box::leak(Box::new(Self {
            store: Box::leak(Box::new(Store::open(flash, layout).unwrap())),
            is_open: Cell::new(true),
            #[cfg(feature = "prepare-webassembly-with-wamr")]
            selected: RefCell::default(),
            #[cfg(feature = "prepare-webassembly-with-wamr")]
            limits: Cell::new(Limits::DEFAULT),
        }))
    }

    /// The index of a board with an empty store.
    pub(super) fn blank() -> &'static Self {
        Self::open(None, &erased(1))
    }

    async fn run(&'static self, device: &mut Device, words: &[&str]) {
        let arguments: Vec<_> = words.iter().map(|word| word.to_string()).collect();
        let result = crate::run(&mut device.standard, &arguments, self).await;
        result.unwrap();
    }
}

/// An erased store with `blocks` blocks for images.
fn erased(blocks: u32) -> Vec<u8> {
    vec![0xff; ((2 + blocks) * BLOCK) as usize]
}

/// Apply the recorded writes of the store to `flash` and start a new record.
fn replay_flash(disk: &UpgradeDisk, flash: &mut [u8]) {
    for (position, bytes) in disk.recorded.lock().unwrap().replace(Vec::new()).unwrap() {
        if position >= FLASH {
            flash[(position - FLASH) as usize..][..bytes.len()].copy_from_slice(&bytes);
        }
    }
}

async fn read(device: &Device, path: &str) -> Vec<u8> {
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    storage.read(path, 512).await.unwrap().unwrap()
}

fn options() -> little_fs::Options {
    little_fs::Options::new(256)
}

/// A device on a new file system of `disk`, with the key of `signer(1)`.
async fn format_disk(standard: &Standard<'static>, disk: &'static UpgradeDisk) -> Device {
    let filesystem = little_fs::FileSystem::new_format(disk, options()).unwrap();
    let device = mount(standard, filesystem).await;
    let tasks = standard.context.task_manager;
    tasks.set_user(device.task, UserIdentifier::ROOT).unwrap();
    virtual_file_system::hierarchy::create_default_hierarchy(device.vfs, device.task)
        .await
        .unwrap();
    let key = public_key(&signer(1));
    write(device.vfs, device.task, KEY_PATH, key.as_bytes()).await;
    device
}
