//! Installed WebAssembly modules in the code store, also after each power cut.
use super::{
    recovery::{UpgradeDisk, mount, on_disk},
    *,
};
use crate::images::{Image, ImageIndex, Limits, hash};
use alloc::vec;
use core::cell::{Cell, RefCell};
use xila::{
    code_store::{Backend, Check, Digest, Error, Layout, Store},
    little_fs, virtual_file_system,
};

#[cfg(feature = "stored-native-programs")]
mod records;

const ARCHIVE: &str = "/temporary/image.xpk";
const CLAIMS: &str = "/configuration/system/packages/images";
/// A second package.
const OTHER: &str = "example.xila.other";
const PROGRAM_PATH: &str = "executables/hello.wasm";
const BLOCK: u32 = 4096;
/// The position of the store in the recorded writes, behind the disk.
const FLASH: Size = 1 << 24;
const INSTALL: &[&str] = &["install", ARCHIVE, "--public-key", KEY_PATH];
const UPGRADE: &[&str] = &["upgrade", ARCHIVE, "--public-key", KEY_PATH];
const REMOVE: &[&str] = &["remove", NAME];
const RECOVER: &[&str] = &["recover"];
/// A module that drops an `i64`, so that the preparation changes one opcode.
const FIRST: &[u8] =
    b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x07\x01\x05\0\x42\x01\x1a\x0b";
/// The same module with another constant.
const SECOND: &[u8] =
    b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x07\x01\x05\0\x42\x02\x1a\x0b";

fn prepared(module: &[u8]) -> Vec<u8> {
    let mut bytes = module.to_vec();
    bytes[module.len() - 2] = 0xc5;
    bytes
}

fn digest(bytes: &[u8]) -> Digest {
    Digest::decode(1, &hash(bytes).unwrap()).unwrap()
}

/// NOR flash that records its writes together with those of the disk.
struct Flash {
    disk: Option<&'static UpgradeDisk>,
    bytes: Vec<u8>,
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
        #[cfg(feature = "stored-native-programs")]
        assert!(!records::is_unread(offset, length));
        Ok(&self.bytes[offset as usize..][..length as usize])
    }
    fn execution_address(&self, offset: u32) -> Result<usize, Error> {
        Ok(offset as usize)
    }
}

pub(super) struct Index {
    store: &'static Store<'static>,
    is_open: Cell<bool>,
    /// The generation, the original digest and the stored digest.
    selected: RefCell<Vec<(u32, Digest, Digest)>>,
    limits: Cell<Limits>,
}

impl ImageIndex for Index {
    fn store(&self) -> Option<&'static Store<'static>> {
        self.is_open.get().then_some(self.store)
    }

    fn clear(&self) {
        self.selected.borrow_mut().clear();
    }

    fn select(&self, image: Image<'_>) {
        assert!([NAME, OTHER].contains(&image.package));
        assert_eq!(image.path, PROGRAM_PATH);
        let selection = (image.generation, image.original, image.stored);
        self.selected.borrow_mut().push(selection);
    }

    fn limits(&self) -> Limits {
        self.limits.get()
    }
}

impl Index {
    fn open(disk: Option<&'static UpgradeDisk>, bytes: &[u8]) -> &'static Self {
        let bytes = bytes.to_vec();
        let layout = Layout {
            identifier: 9,
            start: 0,
            end: bytes.len() as u32,
        };
        let flash = Box::leak(Box::new(Flash { disk, bytes }));
        Box::leak(Box::new(Self {
            store: Box::leak(Box::new(Store::open(flash, layout).unwrap())),
            is_open: Cell::new(true),
            selected: RefCell::default(),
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

    /// The generation of the only image, which must be the prepared `module`.
    fn check(&self, module: &[u8]) -> u32 {
        let [(generation, original, stored)] = self.selected.borrow()[..] else {
            panic!("{:?} is not one image", self.selected);
        };
        assert_eq!(original, digest(module));
        assert_eq!(stored, digest(&prepared(module)));
        self.store
            .inspect(generation, stored, |bytes, _| {
                assert_eq!(bytes, prepared(module))
            })
            .unwrap();
        generation
    }

    fn is_empty(&self) -> bool {
        self.selected.borrow().is_empty()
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

/// The path of the installed program.
fn program() -> String {
    format!("{}/{PROGRAM_PATH}", LAYOUT.bundle(NAME))
}

async fn read(device: &Device, path: &str) -> Vec<u8> {
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    storage.read(path, 512).await.unwrap().unwrap()
}

async fn supply(device: &Device, version: &str, module: &[u8]) {
    let key = signer(1);
    let mut fixture = Fixture::webassembly(version, &key);
    fixture.program_bytes = module;
    write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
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

/// Run `command` after `before`, then recover from a power cut in each of its writes:
/// after the first byte, the first half and the end, or after `every_byte` of the disk.
/// The store has space for one image, so an extent without an owner is an error.
async fn cut(before: &[&str], command: &[&str], every_byte: bool) {
    let standard = testing::initialize(false, false).await;
    let disk = UpgradeDisk::new();
    let mut device = format_disk(&standard, disk).await;
    let mut flash = erased(1);
    let index = Index::open(Some(disk), &flash);
    let mut module = FIRST;
    *disk.recorded.lock().unwrap() = Some(Vec::new());
    supply(&device, "1.0.0", FIRST).await;
    if !before.is_empty() {
        index.run(&mut device, before).await;
        index.check(FIRST);
    }
    if command == UPGRADE {
        module = SECOND;
        supply(&device, "2.0.0", SECOND).await;
    }
    replay_flash(disk, &mut flash);
    let mut image = disk.image();
    index.run(&mut device, command).await;
    if command == REMOVE {
        assert!(index.is_empty());
    } else {
        index.check(module);
    }
    let writes = disk.recorded.lock().unwrap().take().unwrap();
    let mut versions = Vec::new();
    let mut states = 0;
    for (position, bytes) in &writes {
        let count = bytes.len();
        let lengths = if every_byte && *position < FLASH {
            (1..=count).collect()
        } else {
            vec![1, count / 2, count]
        };
        for length in lengths {
            let medium = if *position < FLASH {
                &mut image[*position as usize..]
            } else {
                &mut flash[(*position - FLASH) as usize..]
            };
            // The previous cut already gave this state.
            if medium[..length] == bytes[..length] && states != 0 {
                continue;
            }
            medium[..length].copy_from_slice(&bytes[..length]);
            states += 1;
            disk.restore(&image);
            let filesystem = little_fs::FileSystem::new(disk, options()).unwrap();
            let mut device = mount(&standard, filesystem).await;
            let index = Index::open(None, &flash);
            index.run(&mut device, RECOVER).await;
            let version = device.installed_version().await;
            if let Some(version) = &version {
                let module = if version == "1.0.0" { FIRST } else { SECOND };
                index.check(module);
                assert_eq!(read(&device, &program()).await, module);
                index.run(&mut device, REMOVE).await;
            }
            assert!(index.is_empty());
            assert!(index.store.reserve(BLOCK).is_ok(), "an extent has no owner");
            if !versions.contains(&version) {
                versions.push(version);
            }
        }
    }
    assert_eq!(versions.len(), 2, "{versions:?} in {states} states");
}

#[task::test]
async fn recover_an_installation_cut_in_each_write() {
    cut(&[], INSTALL, false).await;
}

#[task::test]
async fn recover_an_upgrade_cut_in_each_write() {
    cut(INSTALL, UPGRADE, false).await;
}

#[task::test]
async fn recover_a_removal_cut_in_each_write() {
    cut(INSTALL, REMOVE, false).await;
}

#[task::test]
#[ignore = "It takes some minutes. The tests above cut each write three times"]
async fn recover_a_cut_after_every_byte_of_the_disk() {
    cut(&[], INSTALL, true).await;
    cut(INSTALL, UPGRADE, true).await;
    cut(INSTALL, REMOVE, true).await;
}

#[task::test]
async fn a_later_command_prepares_a_missing_image() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(1));
    supply(&device, "1.0.0", FIRST).await;

    // A reservation of another owner does not stop an installation.
    let busy = index.store.reserve(1).unwrap();
    index.run(&mut device, INSTALL).await;
    assert!(index.is_empty());
    drop(busy);
    index.run(&mut device, RECOVER).await;
    index.check(FIRST);

    // A board whose store does not open keeps the command.
    index.is_open.set(false);
    index.run(&mut device, REMOVE).await;
    index.run(&mut device, INSTALL).await;
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    assert!(index.is_empty());
    index.is_open.set(true);
    index.run(&mut device, RECOVER).await;
    let generation = index.check(FIRST);

    // A running program keeps the only extent through the upgrade.
    let stored = digest(&prepared(FIRST));
    let lease = index.store.acquire(generation, stored, Check::FirstUse);
    supply(&device, "2.0.0", SECOND).await;
    index.run(&mut device, UPGRADE).await;
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    assert!(index.is_empty());
    assert!(matches!(index.store.reserve(1), Err(Error::Full)));
    drop(lease);
    index.run(&mut device, RECOVER).await;
    index.check(SECOND);
}

#[task::test]
async fn refused_programs_stay_in_their_file() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(1));
    supply(&device, "1.0.0", FIRST).await;
    let length = FIRST.len() as u32;
    for (command, source_bytes, package_bytes, package_images) in [
        (INSTALL, length - 1, BLOCK, 1),
        (RECOVER, length, BLOCK - 1, 1),
        (RECOVER, length, BLOCK, 0),
    ] {
        index.limits.set(Limits {
            source_bytes,
            package_bytes,
            package_images,
        });
        index.run(&mut device, command).await;
        assert!(index.is_empty());
    }
    index.limits.set(Limits::DEFAULT);

    // The installed file no longer has the digest of the manifest.
    write(device.vfs, device.task, &program(), SECOND).await;
    index.run(&mut device, RECOVER).await;
    assert!(index.is_empty());
    index.run(&mut device, REMOVE).await;

    // The interpreter refuses this module, but the package is valid.
    supply(&device, "1.0.0", b"\0asm").await;
    index.run(&mut device, INSTALL).await;
    assert!(index.is_empty());
    assert!(index.store.reserve(1).is_ok());
}

#[task::test]
async fn an_image_without_a_live_claim_retires() {
    let mut device = Device::new().await;
    // One extent: a new image needs the retirement of the old one.
    let index = Index::open(None, &erased(1));
    supply(&device, "1.0.0", FIRST).await;
    index.run(&mut device, INSTALL).await;
    // The digest suite, the stored digest, the format, the archive and the package of
    // the claim. Then the claim is lost, as with a new root file system.
    for change in [Some(0), Some(1), Some(33), Some(38), Some(70), None] {
        let generation = index.check(FIRST);
        let claim = format!("{CLAIMS}/{generation}");
        if let Some(position) = change {
            let mut bytes = read(&device, &claim).await;
            bytes[position] ^= 1;
            write(device.vfs, device.task, &claim, &bytes).await;
        } else {
            let path = Path::from_str(&claim);
            device.vfs.remove(device.task, path).await.unwrap();
        }
        index.run(&mut device, RECOVER).await;
        assert_ne!(index.check(FIRST), generation, "{change:?}");
        assert!(!on_disk(&device, &claim).await);
    }
    index.run(&mut device, REMOVE).await;
    assert_eq!(index.store.next_active(0), Ok(None));

    // An image that is busy for a short time is not wrong. Each program keeps its image.
    let index = Index::open(None, &erased(2));
    index.run(&mut device, INSTALL).await;
    let generation = index.check(FIRST);
    let key = signer(1);
    let mut other = Fixture::webassembly("1.0.0", &key);
    (other.name, other.program_bytes) = (OTHER, SECOND);
    write(device.vfs, device.task, ARCHIVE, &other.archive()).await;
    index.run(&mut device, INSTALL).await;
    let selected = index.selected.borrow().clone();
    assert_eq!(selected.len(), 2);
    let image = prepared(FIRST);
    let acquire = |_| {
        index
            .store
            .acquire(generation, digest(&image), Check::FirstUse)
    };
    let leases: Vec<_> = (0..u8::MAX).map(acquire).collect();
    index.run(&mut device, RECOVER).await;
    assert_eq!(*index.selected.borrow(), selected);
    drop(leases);
    index.run(&mut device, &["remove", OTHER]).await;
    assert_eq!(index.check(FIRST), generation);
    supply(&device, "1.0.0", FIRST).await;

    // Two claims of one program.
    let claim = read(&device, &format!("{CLAIMS}/{generation}")).await;
    let mut writer = index.store.reserve(image.len() as u32).unwrap();
    writer.write(&image).unwrap();
    let verified = writer.verify(digest(&image)).unwrap();
    let other = format!("{CLAIMS}/{}", verified.activate().unwrap());
    write(device.vfs, device.task, &other, &claim).await;
    index.run(&mut device, RECOVER).await;
    let kept = index.check(FIRST);
    assert_eq!(index.store.next_active(0).unwrap().unwrap().0, kept);
    assert_eq!(index.store.next_active(kept), Ok(None));
    index.run(&mut device, REMOVE).await;

    // A damaged image.
    let disk = UpgradeDisk::new();
    let mut flash = erased(1);
    let index = Index::open(Some(disk), &flash);
    *disk.recorded.lock().unwrap() = Some(Vec::new());
    index.run(&mut device, INSTALL).await;
    let generation = index.check(FIRST);
    replay_flash(disk, &mut flash);
    flash[2 * BLOCK as usize] ^= 1;
    let index = Index::open(None, &flash);
    index.run(&mut device, RECOVER).await;
    assert_ne!(index.check(FIRST), generation);
}

#[task::test]
async fn a_withdrawn_version_changes_no_image() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(2));
    let key = signer(1);
    let mut old = Fixture::webassembly("1.0.0", &key);
    old.program_bytes = FIRST;
    let mut new = Fixture::webassembly("2.0.0", &key);
    new.program_bytes = SECOND;
    let mut registry = Registry::mount(&device).await;
    registry.withdrawn = vec![(NAME, "2.0.0")];
    registry.publish(&[&old, &new]);
    index.run(&mut device, &["install", NAME]).await;
    let generation = index.check(FIRST);

    let arguments = ["upgrade".into(), format!("{NAME}@2.0.0")];
    let refused = crate::run(&mut device.standard, &arguments, index).await;
    let error = refused.unwrap_err();
    assert!(error.contains(WITHDRAWAL_REASON), "{error}");
    assert_eq!(index.check(FIRST), generation);
    assert_eq!(index.store.next_active(generation), Ok(None));
}
