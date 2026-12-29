// Behavioural tests of the Preview 1 imports, driven through a guest that
// imports all 46 functions (`all_imports.wat`) and `fd_control`. Each test builds a sandboxed
// preopen at `/sandbox` (descriptor 3) next to a `/outside` directory the guest
// must never reach. `mod.rs` includes this file once for each engine, with its
// `Backend`.

use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use xila::{
    file_system::{AccessFlags, Flags, ReadyEvents},
    task::TaskIdentifier,
    virtual_file_system::{File, SynchronousDirectory, SynchronousFile, VirtualFileSystem},
};

use super::conformance_backend::{Backend as _, Val};
use super::rights::right;
use crate::host::wasi::context::PartialEntry;
use crate::host::wasi::{
    DirectoryVariant, Error, FileSystemItem, FileVariant, Prestat, WasiContext,
};
use xila::task;

const WAT: &str = include_str!("all_imports.wat");
/// The Preview 1 guest, with the Xila extension `fd_control`.
fn guest_with_control() -> String {
    let import = r#"(module
(import "xila_v1" "fd_control"
  (func $fd_control (param i32 i32 i32 i32 i32 i32) (result i32)))
"#;
    let export = r#"(func (export "fd_control") (param i32 i32 i32 i32 i32 i32) (result i32)
  (call $fd_control (local.get 0) (local.get 1) (local.get 2) (local.get 3)
    (local.get 4) (local.get 5))))
"#;
    let module = WAT.trim_end().strip_suffix(')').unwrap();
    // Imports come before functions.
    module.replacen("(module\n", import, 1) + export
}
const ROOT: i32 = 3;

/// The 46 functions of `wasi_snapshot_preview1`.
const PREVIEW_ONE: [&str; 46] = [
    "args_get",
    "args_sizes_get",
    "clock_res_get",
    "clock_time_get",
    "environ_get",
    "environ_sizes_get",
    "fd_advise",
    "fd_allocate",
    "fd_close",
    "fd_datasync",
    "fd_fdstat_get",
    "fd_fdstat_set_flags",
    "fd_fdstat_set_rights",
    "fd_filestat_get",
    "fd_filestat_set_size",
    "fd_filestat_set_times",
    "fd_pread",
    "fd_prestat_dir_name",
    "fd_prestat_get",
    "fd_pwrite",
    "fd_read",
    "fd_readdir",
    "fd_renumber",
    "fd_seek",
    "fd_sync",
    "fd_tell",
    "fd_write",
    "path_create_directory",
    "path_filestat_get",
    "path_filestat_set_times",
    "path_link",
    "path_open",
    "path_readlink",
    "path_remove_directory",
    "path_rename",
    "path_symlink",
    "path_unlink_file",
    "poll_oneoff",
    "proc_exit",
    "proc_raise",
    "random_get",
    "sched_yield",
    "sock_accept",
    "sock_recv",
    "sock_send",
    "sock_shutdown",
];

fn errno(error: Error) -> i32 {
    i32::from(error)
}
fn i(value: i32) -> Val {
    Val::I32(value)
}
fn l(value: i64) -> Val {
    Val::I64(value)
}

struct Guest {
    backend: Backend,
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    clock: &'static xila::time::Manager<'static>,
}

impl Guest {
    async fn new() -> Self {
        Self::with_preopen(&[], "/sandbox").await
    }

    /// A guest whose preopen is `preopen`, resolved once after the host
    /// created each `(target, link)` symbolic link.
    async fn with_preopen(links: &[(&str, &str)], preopen: &str) -> Self {
        Self::with_memory(links, preopen, 1).await
    }

    /// The same guest, with `pages` pages of memory.
    async fn with_memory(links: &[(&str, &str)], preopen: &str, pages: usize) -> Self {
        let task_manager = xila::task::test_manager();
        let users_manager = Box::leak(Box::new(xila::users::Manager::new()));
        let clock = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
        let file_system =
            xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
                .unwrap();
        let vfs: &'static VirtualFileSystem = Box::leak(Box::new(
            xila::virtual_file_system::initialize(task_manager, users_manager, clock, file_system, 1)
                .unwrap(),
        ));
        let task = task_manager.get_current_task_identifier().await;
        for path in ["/sandbox", "/outside"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        File::write_to_path(vfs, task, "/outside/secret", b"secret")
            .await
            .unwrap();
        for (target, link) in links {
            vfs.create_symlink(
                task,
                xila::file_system::Path::new(target),
                xila::file_system::Path::new(link),
            )
            .await
            .unwrap();
        }
        let context = Box::leak(Box::new(xila::executable::ExecutableContext {
            task_manager,
            users_manager,
            virtual_file_system: vfs,
            graphics_manager: None,
            network_manager: None,
            formats: &[],
            time_manager: clock,
        }));

        let mut wasi = WasiContext {
            files: Default::default(),
            next_fd: 4,
            arguments: Default::default(),
            environment: Default::default(),
            task,
            prestats: Default::default(),
            exit_code: None,
        };
        wasi.files.insert(
            ROOT as u32,
            FileSystemItem::Directory(DirectoryVariant::preopen(vfs, task, preopen).await.unwrap())
                .into(),
        );
        wasi.prestats.insert(
            ROOT as u32,
            Prestat {
                name: b"/".to_vec(),
            },
        );
        let standard_output = SynchronousFile::open(
            vfs,
            task,
            "/outside/secret",
            Flags::new(AccessFlags::READ_WRITE, None, None),
        )
        .unwrap();
        wasi.files.insert(
            1,
            FileSystemItem::StandardOutput(FileVariant {
                file: standard_output,
            })
            .into(),
        );

        let memory = r#"(memory (export "memory") "#;
        let source =
            guest_with_control().replace(&format!("{memory}1)"), &format!("{memory}{pages})"));
        let backend = Backend::new(context, wasi, &source);
        Self {
            backend,
            vfs,
            task,
            clock,
        }
    }

    fn try_call(&mut self, name: &str, arguments: &[Val]) -> Result<i32, String> {
        self.backend.try_call(name, arguments)
    }

    /// Calls `name` in the executor, so that a call can wait on a timer.
    async fn call_waiting(&mut self, name: &str, arguments: &[Val]) -> i32 {
        self.backend.run(name, arguments, false).await.unwrap()
    }

    fn call(&mut self, name: &str, arguments: &[Val]) -> i32 {
        self.try_call(name, arguments).unwrap()
    }

    fn put(&mut self, address: usize, bytes: &[u8]) {
        self.backend.memory()[address..address + bytes.len()].copy_from_slice(bytes);
    }

    fn get(&mut self, address: usize, length: usize) -> Vec<u8> {
        self.backend.memory()[address..address + length].to_vec()
    }

    fn u64_at(&mut self, address: usize) -> u64 {
        u64::from_le_bytes(self.get(address, 8).try_into().unwrap())
    }

    fn u32_at(&mut self, address: usize) -> u32 {
        u32::from_le_bytes(self.get(address, 4).try_into().unwrap())
    }

    /// Write a path into guest memory and return its (pointer, length) arguments.
    fn text(&mut self, slot: usize, text: &str) -> [Val; 2] {
        let address = 4096 + slot * 256;
        self.put(address, text.as_bytes());
        [i(address as i32), i(text.len() as i32)]
    }

    fn with_path(&mut self, name: &str, directory: i32, path: &str) -> i32 {
        let [pointer, length] = self.text(0, path);
        self.call(name, &[i(directory), pointer, length])
    }

    /// `path_open` below the preopen, following a final link; the descriptor or the errno.
    fn open_with(&mut self, path: &str, oflags: i32, rights: i64) -> Result<i32, i32> {
        self.open_lookup(FOLLOW, path, oflags, rights)
    }

    /// `path_open` below the preopen with explicit `lookupflags`.
    fn open_lookup(
        &mut self,
        lookup: i32,
        path: &str,
        oflags: i32,
        rights: i64,
    ) -> Result<i32, i32> {
        self.open_at(ROOT, lookup, path, oflags, (rights, 0))
    }

    fn open_at(
        &mut self,
        directory: i32,
        lookup: i32,
        path: &str,
        oflags: i32,
        rights: (i64, i64),
    ) -> Result<i32, i32> {
        self.sync_all();
        let [pointer, length] = self.text(0, path);
        let status = self.call(
            "path_open",
            &[
                i(directory),
                i(lookup),
                pointer,
                length,
                i(oflags),
                l(rights.0),
                l(rights.1),
                i(0),
                i(8000),
            ],
        );
        match status {
            0 => Ok(self.u32_at(8000) as i32),
            error => Err(error),
        }
    }

    /// Open (and create) a file for reading and writing.
    fn create(&mut self, path: &str) -> i32 {
        self.open_with(path, CREATE, TEST_FILE_RIGHTS).unwrap()
    }

    fn open(&mut self, path: &str, rights: i64) -> Result<i32, i32> {
        self.open_with(path, 0, rights)
    }

    /// Put `bytes` at the start of a new file and return its descriptor.
    fn file_with(&mut self, path: &str, bytes: &[u8]) -> i32 {
        let fd = self.create(path);
        self.put(1200, bytes);
        self.put(1024, &1200u32.to_le_bytes());
        self.put(1028, &(bytes.len() as u32).to_le_bytes());
        assert_eq!(
            self.call("fd_pwrite", &[i(fd), i(1024), i(1), l(0), i(1100)]),
            0
        );
        fd
    }

    fn pread(&mut self, fd: i32, offset: i64, length: usize) -> Result<Vec<u8>, i32> {
        self.put(1024, &1500u32.to_le_bytes());
        self.put(1028, &(length as u32).to_le_bytes());
        match self.call("fd_pread", &[i(fd), i(1024), i(1), l(offset), i(1100)]) {
            0 => {
                let used = self.u32_at(1100) as usize;
                Ok(self.get(1500, used))
            }
            error => Err(error),
        }
    }

    fn pwrite(&mut self, fd: i32, offset: i64, bytes: &[u8]) -> Result<usize, i32> {
        self.put(1500, bytes);
        self.put(1024, &1500u32.to_le_bytes());
        self.put(1028, &(bytes.len() as u32).to_le_bytes());
        match self.call("fd_pwrite", &[i(fd), i(1024), i(1), l(offset), i(1100)]) {
            0 => Ok(self.u32_at(1100) as usize),
            error => Err(error),
        }
    }

    fn tell(&mut self, fd: i32) -> Result<u64, i32> {
        match self.call("fd_tell", &[i(fd), i(1100)]) {
            0 => Ok(self.u64_at(1100)),
            error => Err(error),
        }
    }

    fn rename(&mut self, from: &str, to: &str) -> i32 {
        let [from_pointer, from_length] = self.text(0, from);
        let [to_pointer, to_length] = self.text(1, to);
        self.call(
            "path_rename",
            &[
                i(ROOT),
                from_pointer,
                from_length,
                i(ROOT),
                to_pointer,
                to_length,
            ],
        )
    }

    fn link(&mut self, lookup: i32, from: &str, to: &str) -> i32 {
        let [from_pointer, from_length] = self.text(0, from);
        let [to_pointer, to_length] = self.text(1, to);
        self.call(
            "path_link",
            &[
                i(ROOT),
                i(lookup),
                from_pointer,
                from_length,
                i(ROOT),
                to_pointer,
                to_length,
            ],
        )
    }

    fn symlink(&mut self, target: &str, link: &str) {
        let [target_pointer, target_length] = self.text(0, target);
        let [link_pointer, link_length] = self.text(1, link);
        assert_eq!(
            self.call(
                "path_symlink",
                &[
                    target_pointer,
                    target_length,
                    i(ROOT),
                    link_pointer,
                    link_length
                ]
            ),
            0
        );
    }

    fn path_set_times(
        &mut self,
        lookup: i32,
        path: &str,
        atime: i64,
        mtime: i64,
        flags: i32,
    ) -> i32 {
        let [pointer, length] = self.text(0, path);
        self.call(
            "path_filestat_set_times",
            &[
                i(ROOT),
                i(lookup),
                pointer,
                length,
                l(atime),
                l(mtime),
                i(flags),
            ],
        )
    }

    /// LittleFS keeps written data in the handle until it is synchronised;
    /// make every open file visible to path-based inspection.
    fn sync_all(&mut self) {
        for descriptor in self.backend.wasi().files.values_mut() {
            if let FileSystemItem::File(FileVariant { file }) = &mut descriptor.item {
                file.flush().unwrap();
            }
        }
    }

    /// Size, access and modification seconds of a path of the sandbox.
    async fn stat(&mut self, path: &str) -> Option<(u64, u64, u64)> {
        self.sync_all();
        let path = format!("/sandbox/{path}");
        self.vfs
            .get_statistics_for_task(self.task, &path.as_str())
            .await
            .ok()
            .map(|s| (s.size, s.access.as_u64(), s.modification.as_u64()))
    }

    async fn exists(&mut self, path: &str) -> bool {
        self.stat(path).await.is_some()
    }

    async fn contents(&mut self, path: &str) -> Vec<u8> {
        let size = self.stat(path).await.unwrap().0 as usize;
        let path = format!("/sandbox/{path}");
        let mut bytes = alloc::vec![0; size];
        File::read_slice_from_path(self.vfs, self.task, path.as_str(), &mut bytes)
            .await
            .unwrap();
        bytes
    }

    /// Size of an open file as its own descriptor reports it.
    fn size_of(&mut self, fd: i32) -> u64 {
        assert_eq!(self.call("fd_filestat_get", &[i(fd), i(1300)]), 0);
        self.u64_at(1300 + 32)
    }

    fn fdstat(&mut self, fd: i32) -> Result<(u8, u16, u64, u64), i32> {
        match self.call("fd_fdstat_get", &[i(fd), i(1100)]) {
            0 => Ok((
                self.get(1100, 1)[0],
                u16::from_le_bytes(self.get(1102, 2).try_into().unwrap()),
                self.u64_at(1108),
                self.u64_at(1116),
            )),
            error => Err(error),
        }
    }
}

/// `lookupflags::SYMLINK_FOLLOW`.
const FOLLOW: i32 = 1;
const NO_FOLLOW: i32 = 0;
/// `oflags`.
const CREATE: i32 = 1;
const DIRECTORY: i32 = 2;
const EXCLUSIVE: i32 = 4;
const TRUNCATE: i32 = 8;

const READ: i64 = 1 << 1;
const WRITE: i64 = 1 << 6;
const SEEK: i64 = 1 << 2;
const TEST_FILE_RIGHTS: i64 = (right::FD_DATASYNC
    | right::FD_READ
    | right::FD_SEEK
    | right::FD_FDSTAT_SET_FLAGS
    | right::FD_SYNC
    | right::FD_TELL
    | right::FD_WRITE
    | right::FD_ADVISE
    | right::FD_ALLOCATE
    | right::FD_FILESTAT_GET
    | right::FD_FILESTAT_SET_SIZE
    | right::FD_FILESTAT_SET_TIMES) as i64;

#[task::test]
async fn the_guest_imports_every_preview_one_function_and_each_one_is_provided() {
    let mut imported: Vec<String> = WAT
        .lines()
        .filter_map(|line| line.trim().strip_prefix("(import "))
        .map(|import| {
            let import = import
                .strip_prefix("\"wasi_snapshot_preview1\" \"")
                .unwrap();
            assert!(import.contains("(func "));
            import[..import.find('"').unwrap()].into()
        })
        .collect();
    imported.sort();
    let mut expected: Vec<String> = PREVIEW_ONE.iter().map(|name| (*name).into()).collect();
    expected.sort();
    assert_eq!(imported, expected);
    // Instantiation fails on the first import the host does not define.
    Guest::new().await;
}

#[task::test]
async fn a_real_guest_creates_resizes_renames_and_removes() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.call("scenario", &[]), 0);
    assert!(!guest.exists("d").await);
    assert!(!guest.exists("a.txt").await);
}

/// Decode the directory records `fd_readdir` wrote: (next cookie, inode, name, type).
fn directory_records(bytes: &[u8]) -> Vec<(u64, u64, String, u8)> {
    let mut records = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let next = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        let inode = u64::from_le_bytes(bytes[offset + 8..offset + 16].try_into().unwrap());
        let name_length =
            u32::from_le_bytes(bytes[offset + 16..offset + 20].try_into().unwrap()) as usize;
        let kind = bytes[offset + 20];
        assert_eq!(&bytes[offset + 21..offset + 24], &[0, 0, 0]);
        let name = core::str::from_utf8(&bytes[offset + 24..offset + 24 + name_length]).unwrap();
        records.push((next, inode, name.to_string(), kind));
        offset += 24 + name_length;
    }
    records
}

#[task::test]
async fn fd_readdir_writes_whole_records_and_resumes_from_the_cookie() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "list"), 0);
    for name in ["alpha", "beta", "gamma"] {
        File::write_to_path(
            guest.vfs,
            guest.task,
            format!("/sandbox/list/{name}").as_str(),
            b"",
        )
        .await
        .unwrap();
    }
    let directory = guest.open_directory("list", right::FD_READDIR);
    let readdir = |guest: &mut Guest, length: i32, cookie: i64| -> (i32, Vec<u8>) {
        guest.put(2000, &[0xee; 512]);
        let status = guest.call(
            "fd_readdir",
            &[i(directory), i(2000), i(length), l(cookie), i(1300)],
        );
        let written = guest.u32_at(1300) as usize;
        (status, guest.get(2000, written))
    };

    // A large buffer returns every entry in order, "." and ".." first, and the
    // cookie of each record is the index of the entry that follows it.
    let (status, bytes) = readdir(&mut guest, 512, 0);
    assert_eq!(status, 0);
    let whole_bytes = bytes.clone();
    let all = directory_records(&bytes);
    let names: Vec<&str> = all.iter().map(|record| record.2.as_str()).collect();
    assert_eq!(names, [".", "..", "alpha", "beta", "gamma"]);
    let cookies: Vec<u64> = all.iter().map(|record| record.0).collect();
    assert_eq!(cookies, [1, 2, 3, 4, 5]);
    assert_eq!(all[2].3, 4, "a regular file");

    // A small buffer is filled completely: the last record is written truncated.
    let first_two = 25 + 26;
    let (status, bytes) = readdir(&mut guest, (first_two + 24 + 5 - 1) as i32, 0);
    assert_eq!(status, 0);
    assert_eq!(bytes.len(), first_two + 24 + 5 - 1);
    assert_eq!(directory_records(&bytes[..first_two]), all[..2]);
    assert_eq!(
        &bytes[first_two..],
        &whole_bytes[first_two..first_two + 24 + 4]
    );

    // Resuming from a record's cookie continues with the next entry.
    let (status, bytes) = readdir(&mut guest, 512, 2);
    assert_eq!(status, 0);
    assert_eq!(directory_records(&bytes), all[2..]);
    let (status, bytes) = readdir(&mut guest, 24 + 4, 3);
    assert_eq!(status, 0);
    assert_eq!(directory_records(&bytes), all[3..4]);
    assert_eq!(bytes.len(), 24 + 4);

    // At the end the call succeeds with no bytes; past it the cookie is invalid.
    let (status, bytes) = readdir(&mut guest, 512, 5);
    assert_eq!(status, 0);
    assert!(bytes.is_empty());
    let (status, _) = readdir(&mut guest, 512, 6);
    assert_eq!(status, errno(Error::Inval));

    // A buffer shorter than the first record is still filled with its prefix.
    let (status, bytes) = readdir(&mut guest, 24, 0);
    assert_eq!(status, 0);
    assert_eq!(bytes, whole_bytes[..24]);

    // A truncated first record, then cookie 0 again: the new scan returns each
    // entry one time. The name of "." has 1 byte, so 24 bytes is the longest
    // truncated first record.
    for length in 1..=24 {
        readdir(&mut guest, length, 0);
        assert_eq!(partial_cookie(&mut guest, directory), None);
        assert_eq!(readdir(&mut guest, 512, 0), (0, whole_bytes.clone()));
    }
    // Cookie 0 also drops the kept entry of a later record.
    readdir(&mut guest, 24, 2);
    assert_eq!(partial_cookie(&mut guest, directory), Some(2));
    assert_eq!(readdir(&mut guest, 512, 0), (0, whole_bytes.clone()));
    assert_eq!(partial_cookie(&mut guest, directory), None);

    // A record split at every byte offset of its header and name: the buffer is
    // always filled and holds a prefix of the record; the previous record's
    // cookie returns it whole.
    for length in 1..=(24 + 5) {
        let (status, bytes) = readdir(&mut guest, length, 2);
        assert_eq!(status, 0);
        assert_eq!(bytes.len(), length as usize);
        assert_eq!(bytes, whole_bytes[first_two..first_two + length as usize]);
    }
    // A buffer exactly one record long holds that record and nothing more.
    let (status, bytes) = readdir(&mut guest, 24 + 5, 2);
    assert_eq!(status, 0);
    assert_eq!(directory_records(&bytes), all[2..3]);
    let cursor = guest
        .backend
        .wasi()
        .get_synchronous_directory(directory as u32)
        .unwrap();
    assert_eq!(cursor.get_position().unwrap(), all[2].0);
    let (status, bytes) = readdir(&mut guest, 512, all[2].0 as i64);
    assert_eq!(status, 0);
    assert_eq!(directory_records(&bytes), all[3..]);

    // The end-of-directory cookie reports no bytes without touching the directory.
    let (status, bytes) = readdir(&mut guest, 512, -1);
    assert_eq!(status, 0);
    assert!(bytes.is_empty());
}

#[task::test]
async fn fd_readdir_resumes_at_memory_file_system_positions() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "memory"), 0);
    guest
        .vfs
        .mount_file_system(
            xila::memory_file_system::FileSystem::new(),
            &"/sandbox/memory",
            guest.task,
        )
        .await
        .unwrap();
    for path in ["memory/removed", "memory/first", "memory/second"] {
        assert_eq!(guest.with_path("path_create_directory", ROOT, path), 0);
    }
    assert_eq!(
        guest.with_path("path_remove_directory", ROOT, "memory/removed"),
        0
    );

    let directory = guest.open_directory("memory", right::FD_READDIR);
    let read = |guest: &mut Guest, length: i32, cookie: u64| {
        assert_eq!(
            guest.call(
                "fd_readdir",
                &[i(directory), i(2000), i(length), l(cookie as i64), i(1300)],
            ),
            0
        );
        let written = guest.u32_at(1300) as usize;
        directory_records(&guest.get(2000, written))
    };

    let first_page = read(&mut guest, 25 + 26 + 24 + 5, 0);
    assert_eq!(first_page.len(), 3);
    assert_eq!(first_page[2].2, "first");
    let cookie = first_page[2].0;
    assert!(cookie > 3);
    let second_page = read(&mut guest, 512, cookie);
    assert_eq!(second_page.len(), 1);
    assert_eq!(second_page[0].2, "second");
    // Restore the same position after moving past it.
    assert_eq!(read(&mut guest, 512, cookie), second_page);
}

/// What a guest does between two pages of one scan.
#[derive(Clone, Copy)]
enum BetweenPages {
    /// Remove the files of the last page, as `rm -r` does.
    Remove,
    /// Create a file that sorts before each listed file.
    Create,
}

#[task::test]
async fn fd_readdir_returns_each_entry_once_while_entries_are_removed_or_added() {
    // xila-project/applications#330: after a removal or a creation, a LittleFS
    // position no longer counts the entries before it. The cookie of the guest
    // must still continue at the next entry.
    let mut guest = Guest::new().await;
    let names: Vec<String> = (0..40).map(|index| format!("entry-{index:03}")).collect();
    // Three whole records, then three whole records and a truncated one.
    let exact = 3 * (24 + 9);
    let truncated = exact + 1;
    for (case, (length, between_pages)) in [
        (exact, BetweenPages::Remove),
        (truncated, BetweenPages::Remove),
        (exact, BetweenPages::Create),
        (truncated, BetweenPages::Create),
    ]
    .into_iter()
    .enumerate()
    {
        let list = format!("list-{case}");
        assert_eq!(guest.with_path("path_create_directory", ROOT, &list), 0);
        for name in &names {
            let path = format!("/sandbox/{list}/{name}");
            File::write_to_path(guest.vfs, guest.task, path.as_str(), b"")
                .await
                .unwrap();
        }
        let directory = guest.open_directory(&list, right::FD_READDIR);
        let mut listed = Vec::new();
        let mut cookie = 0;
        // The bound stops a scan that does not reach the end.
        for page in 0..names.len() {
            assert_eq!(
                guest.call(
                    "fd_readdir",
                    &[i(directory), i(2000), i(length), l(cookie), i(1300)],
                ),
                0
            );
            let written = guest.u32_at(1300) as usize;
            let bytes = guest.get(2000, written);
            // Drop the truncated record at the end of a full page.
            let mut whole = 0;
            while let Some(header) = bytes.get(whole..whole + 24) {
                let end =
                    whole + 24 + u32::from_le_bytes(header[16..20].try_into().unwrap()) as usize;
                if end > bytes.len() {
                    break;
                }
                whole = end;
            }
            for (next, _, name, _) in directory_records(&bytes[..whole]) {
                cookie = next as i64;
                if name.starts_with("entry-") {
                    if let BetweenPages::Remove = between_pages {
                        let path = format!("{list}/{name}");
                        assert_eq!(guest.with_path("path_unlink_file", ROOT, &path), 0);
                    }
                    listed.push(name);
                }
            }
            if written < length as usize {
                break;
            }
            if let BetweenPages::Create = between_pages {
                let path = format!("/sandbox/{list}/added-{page:03}");
                File::write_to_path(guest.vfs, guest.task, path.as_str(), b"")
                    .await
                    .unwrap();
            }
        }
        assert_eq!(listed, names, "case {case}");
    }
}

#[task::test]
async fn fd_readdir_truncates_a_name_longer_than_the_buffer() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "long"), 0);
    let name = "n".repeat(100);
    File::write_to_path(
        guest.vfs,
        guest.task,
        format!("/sandbox/long/{name}").as_str(),
        b"",
    )
    .await
    .unwrap();
    let directory = guest.open_directory("long", right::FD_READDIR);
    let readdir = |guest: &mut Guest, length: i32, cookie: i64| -> Vec<u8> {
        guest.put(2000, &[0xee; 512]);
        let status = guest.call(
            "fd_readdir",
            &[i(directory), i(2000), i(length), l(cookie), i(1300)],
        );
        assert_eq!(status, 0);
        let written = guest.u32_at(1300) as usize;
        guest.get(2000, written)
    };

    // The long entry follows "." and ".."; with a buffer shorter than its name the
    // call still fills the buffer with the start of the record.
    let whole = readdir(&mut guest, 512, 2);
    assert_eq!(whole.len(), 24 + 100);
    assert_eq!(directory_records(&whole)[0].2, name);
    let truncated = readdir(&mut guest, 40, 2);
    assert_eq!(truncated.len(), 40);
    assert_eq!(truncated, whole[..40]);
    // Retrying from the same cookie with a larger buffer returns it whole. The
    // host keeps the entry, so the directory does not seek.
    assert_eq!(partial_cookie(&mut guest, directory), Some(2));
    assert_eq!(readdir(&mut guest, 24 + 100, 2), whole);
    assert_eq!(partial_cookie(&mut guest, directory), None);

    // The retry uses the kept entry: a changed name in the host reaches the guest.
    readdir(&mut guest, 40, 2);
    let kept = "k".repeat(100);
    partial_entry(&mut guest, directory)
        .as_mut()
        .unwrap()
        .entry
        .name = kept.clone();
    assert_eq!(
        directory_records(&readdir(&mut guest, 24 + 100, 2))[0].2,
        kept
    );

    // Another cookie drops the entry that the host kept.
    readdir(&mut guest, 40, 2);
    assert_eq!(directory_records(&readdir(&mut guest, 26, 1))[0].2, "..");
    assert_eq!(partial_cookie(&mut guest, directory), None);

    // A new scan starts at cookie 0 and reads the directory again.
    readdir(&mut guest, 4, 0);
    assert_eq!(partial_cookie(&mut guest, directory), None);
}

/// The entry that the host keeps for the next `fd_readdir`.
fn partial_entry(guest: &mut Guest, directory: i32) -> &mut Option<Box<PartialEntry>> {
    let item = guest.backend.wasi().get_file_system_item(directory as u32);
    let Some(FileSystemItem::Directory(variant)) = item else {
        panic!("not a directory");
    };
    &mut variant.partial_entry
}

fn partial_cookie(guest: &mut Guest, directory: i32) -> Option<u64> {
    partial_entry(guest, directory)
        .as_ref()
        .map(|partial| partial.cookie)
}

#[task::test]
async fn fd_advise_validates_and_otherwise_succeeds() {
    let mut guest = Guest::new().await;
    let fd = guest.create("f");
    for advice in 0..6 {
        assert_eq!(guest.call("fd_advise", &[i(fd), l(0), l(10), i(advice)]), 0);
    }
    assert_eq!(
        guest.call("fd_advise", &[i(fd), l(0), l(0), i(6)]),
        errno(Error::Inval)
    );
    assert_eq!(
        guest.call("fd_advise", &[i(fd), l(0), l(0), i(-1)]),
        errno(Error::Inval)
    );
    assert_eq!(
        guest.call("fd_advise", &[i(99), l(0), l(0), i(0)]),
        errno(Error::Badf)
    );
    assert_eq!(
        guest.call("fd_advise", &[i(ROOT), l(0), l(0), i(0)]),
        errno(Error::Isdir)
    );
}

#[task::test]
async fn fd_allocate_grows_but_never_shrinks() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"0123456789");
    assert_eq!(guest.call("fd_allocate", &[i(fd), l(0), l(4)]), 0);
    assert_eq!(guest.stat("f").await.unwrap().0, 10);
    assert_eq!(guest.call("fd_allocate", &[i(fd), l(8), l(8)]), 0);
    assert_eq!(guest.stat("f").await.unwrap().0, 16);
    // The new bytes read as zero, and the old ones are untouched.
    assert_eq!(guest.pread(fd, 8, 8).unwrap(), b"89\0\0\0\0\0\0");
    assert_eq!(
        guest.call("fd_allocate", &[i(fd), l(0), l(0)]),
        errno(Error::Inval)
    );
    // 0xffff_ffff_ffff_ffff + 2 overflows the 64-bit file size.
    assert_eq!(
        guest.call("fd_allocate", &[i(fd), l(-1), l(2)]),
        errno(Error::Fbig)
    );
    assert_eq!(
        guest.call("fd_allocate", &[i(ROOT), l(0), l(1)]),
        errno(Error::Isdir)
    );
    assert_eq!(
        guest.call("fd_allocate", &[i(99), l(0), l(1)]),
        errno(Error::Badf)
    );
    let read_only = guest.open("f", READ | right::FD_ALLOCATE as i64).unwrap();
    assert_eq!(
        guest.call("fd_allocate", &[i(read_only), l(0), l(100)]),
        errno(Error::Badf)
    );
    assert_eq!(guest.stat("f").await.unwrap().0, 16);
}

#[task::test]
async fn fd_sync_and_fd_datasync_flush_files_and_accept_directories() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"data");
    for name in ["fd_sync", "fd_datasync"] {
        assert_eq!(guest.call(name, &[i(fd)]), 0, "{name}");
        assert_eq!(guest.call(name, &[i(ROOT)]), 0, "{name} on a directory");
        assert_eq!(guest.call(name, &[i(99)]), errno(Error::Badf), "{name}");
        assert_eq!(guest.call(name, &[i(-1)]), errno(Error::Badf), "{name}");
    }
}

#[task::test]
async fn positioned_io_never_touches_the_cursor() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"hello world");
    assert_eq!(guest.tell(fd), Ok(0));
    assert_eq!(guest.pread(fd, 6, 5).unwrap(), b"world");
    assert_eq!(guest.tell(fd), Ok(0));
    // A read that crosses the end is short; one that starts there is empty.
    assert_eq!(guest.pread(fd, 8, 100).unwrap(), b"rld");
    assert_eq!(guest.pread(fd, 11, 4).unwrap(), b"");
    assert_eq!(guest.pwrite(fd, 6, b"WORLD"), Ok(5));
    assert_eq!(guest.contents("f").await, b"hello WORLD");
    assert_eq!(guest.tell(fd), Ok(0));
    // The ordinary cursor still works independently: seek, then tell.
    guest.put(1024, &1500u32.to_le_bytes());
    guest.put(1028, &4u32.to_le_bytes());
    assert_eq!(guest.call("fd_read", &[i(fd), i(1024), i(1), i(1100)]), 0);
    assert_eq!(guest.tell(fd), Ok(4));
    assert_eq!(guest.pread(fd, 0, 2).unwrap(), b"he");
    assert_eq!(guest.tell(fd), Ok(4));
    assert_eq!(guest.call("fd_seek", &[i(fd), l(-1), i(2), i(1100)]), 0);
    assert_eq!(guest.tell(fd), Ok(10));
    // Writing past the end extends the file; the gap reads as zero.
    assert_eq!(guest.pwrite(fd, 14, b"!"), Ok(1));
    assert_eq!(guest.pread(fd, 10, 5).unwrap(), b"D\0\0\0!");
    assert_eq!(guest.tell(fd), Ok(10));
}

#[task::test]
async fn positioned_io_handles_vectors_and_validates_before_moving_bytes() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"abcdefgh");
    // Two iovecs: 3 bytes then 10 bytes of buffer; the second read is short.
    guest.put(1024, &1500u32.to_le_bytes());
    guest.put(1028, &3u32.to_le_bytes());
    guest.put(1032, &1600u32.to_le_bytes());
    guest.put(1036, &10u32.to_le_bytes());
    assert_eq!(
        guest.call("fd_pread", &[i(fd), i(1024), i(2), l(1), i(1100)]),
        0
    );
    assert_eq!(guest.u32_at(1100), 7);
    assert_eq!(guest.get(1500, 3), b"bcd");
    assert_eq!(guest.get(1600, 4), b"efgh");
    // A vector outside memory, or an output pointer outside memory: EFAULT,
    // and nothing was written.
    guest.put(1032, &0xffff_fff0u32.to_le_bytes());
    assert_eq!(
        guest.call("fd_pwrite", &[i(fd), i(1024), i(2), l(0), i(1100)]),
        errno(Error::Fault)
    );
    assert_eq!(
        guest.call("fd_pwrite", &[i(fd), i(1024), i(1), l(0), i(0x1_0000)]),
        errno(Error::Fault)
    );
    assert_eq!(guest.contents("f").await, b"abcdefgh");
}

#[task::test]
async fn positioned_io_rejects_the_wrong_kind_of_descriptor_and_access() {
    let mut guest = Guest::new().await;
    guest.file_with("f", b"data");
    let read_only = guest
        .open("f", READ | SEEK | right::FD_TELL as i64)
        .unwrap();
    let write_only = guest.open("f", WRITE | SEEK).unwrap();
    assert_eq!(
        guest.pwrite(read_only, 0, b"x"),
        Err(errno(Error::Notcapable))
    );
    assert_eq!(guest.pread(write_only, 0, 1), Err(errno(Error::Notcapable)));
    assert_eq!(guest.pread(read_only, 0, 4).unwrap(), b"data");
    assert_eq!(guest.pread(ROOT, 0, 1), Err(errno(Error::Isdir)));
    assert_eq!(guest.pwrite(ROOT, 0, b"x"), Err(errno(Error::Isdir)));
    assert_eq!(guest.pread(99, 0, 1), Err(errno(Error::Badf)));
    // Standard streams have no position.
    assert_eq!(guest.pread(1, 0, 1), Err(errno(Error::Spipe)));
    assert_eq!(guest.pwrite(1, 0, b"x"), Err(errno(Error::Spipe)));
    assert_eq!(guest.tell(1), Err(errno(Error::Spipe)));
    assert_eq!(guest.tell(ROOT), Err(errno(Error::Isdir)));
    assert_eq!(guest.tell(99), Err(errno(Error::Badf)));
    assert_eq!(
        guest.call("fd_tell", &[i(read_only), i(0x1_0000)]),
        errno(Error::Fault)
    );
}

#[task::test]
async fn fd_filestat_set_size_resizes_in_both_directions() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"0123456789");
    assert_eq!(guest.call("fd_filestat_set_size", &[i(fd), l(4)]), 0);
    assert_eq!(guest.size_of(fd), 4);
    assert_eq!(guest.pread(fd, 0, 10).unwrap(), b"0123");
    assert_eq!(guest.call("fd_filestat_set_size", &[i(fd), l(6)]), 0);
    assert_eq!(guest.size_of(fd), 6);
    assert_eq!(guest.pread(fd, 0, 10).unwrap(), b"0123\0\0");
    assert_eq!(guest.tell(fd), Ok(0));
    let read_only = guest
        .open("f", READ | right::FD_FILESTAT_SET_SIZE as i64)
        .unwrap();
    assert_eq!(
        guest.call("fd_filestat_set_size", &[i(read_only), l(1)]),
        errno(Error::Badf)
    );
    assert_eq!(
        guest.call("fd_filestat_set_size", &[i(ROOT), l(1)]),
        errno(Error::Isdir)
    );
    assert_eq!(
        guest.call("fd_filestat_set_size", &[i(99), l(1)]),
        errno(Error::Badf)
    );
}

const ATIM: i32 = 1;
const ATIM_NOW: i32 = 2;
const MTIM: i32 = 4;
const MTIM_NOW: i32 = 8;
const SECOND: i64 = 1_000_000_000;

#[task::test]
async fn fd_filestat_set_times_applies_exactly_the_requested_fields() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"x");
    let call = |guest: &mut Guest, atime, mtime, flags| {
        guest.call(
            "fd_filestat_set_times",
            &[i(fd), l(atime), l(mtime), i(flags)],
        )
    };
    assert_eq!(call(&mut guest, 100 * SECOND, 200 * SECOND, ATIM | MTIM), 0);
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert_eq!((access, modification), (100, 200));
    // Only one field set: the other keeps its value.
    assert_eq!(call(&mut guest, 111 * SECOND, 999 * SECOND, ATIM), 0);
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert_eq!((access, modification), (111, 200));
    assert_eq!(
        call(&mut guest, 999 * SECOND, 222 * SECOND + 999_999_999, MTIM),
        0
    );
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert_eq!((access, modification), (111, 222));
    // No flag: nothing changes, and the values are not even read.
    assert_eq!(call(&mut guest, 5 * SECOND, 5 * SECOND, 0), 0);
    assert_eq!(guest.stat("f").await.unwrap().1, 111);
    // The invalid combinations.
    for flags in [ATIM | ATIM_NOW, MTIM | MTIM_NOW, 16, -1, 1 << 20] {
        assert_eq!(
            call(&mut guest, 1, 1, flags),
            errno(Error::Inval),
            "{flags}"
        );
    }
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert_eq!((access, modification), (111, 222));
    assert_eq!(
        guest.call("fd_filestat_set_times", &[i(99), l(0), l(0), i(ATIM)]),
        errno(Error::Badf)
    );
}

#[task::test]
async fn filestat_reports_the_status_change_time_and_the_mount() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"data");
    // Distinct access and modification times, so every timestamp field of the
    // filestat is checked against its own statistics field.
    assert_eq!(
        guest.call(
            "fd_filestat_set_times",
            &[i(fd), l(111 * SECOND), l(222 * SECOND), i(ATIM | MTIM)]
        ),
        0
    );
    guest.sync_all();
    let path = "/sandbox/f".to_string();
    let statistics = guest
        .vfs
        .get_statistics_for_task(guest.task, &path.as_str())
        .await
        .unwrap();
    assert_eq!(
        (statistics.access.as_u64(), statistics.modification.as_u64()),
        (111, 222)
    );
    let check_filestat = |guest: &mut Guest, buffer: usize| {
        assert_ne!(statistics.mount, 0);
        assert_eq!(guest.u64_at(buffer), u64::from(statistics.mount), "dev");
        assert_eq!(guest.u64_at(buffer + 8), statistics.inode, "ino");
        assert_eq!(guest.get(buffer + 16, 1)[0], 4, "filetype");
        assert_eq!(guest.u64_at(buffer + 24), statistics.links, "nlink");
        assert_eq!(guest.u64_at(buffer + 32), statistics.size, "size");
        assert_eq!(
            guest.u64_at(buffer + 40),
            statistics.access.as_u64() * 1_000_000_000,
            "atime"
        );
        assert_eq!(
            guest.u64_at(buffer + 48),
            statistics.modification.as_u64() * 1_000_000_000,
            "mtime"
        );
        // `ctim` is the last status change time, not the creation time.
        assert_eq!(
            guest.u64_at(buffer + 56),
            statistics.status.as_u64() * 1_000_000_000,
            "ctime"
        );
    };
    // Through the open descriptor, then through the path beneath the preopen.
    assert_eq!(guest.call("fd_filestat_get", &[i(fd), i(1300)]), 0);
    check_filestat(&mut guest, 1300);
    let [pointer, length] = guest.text(0, "f");
    assert_eq!(
        guest.call(
            "path_filestat_get",
            &[i(ROOT), i(NO_FOLLOW), pointer, length, i(1300)]
        ),
        0
    );
    check_filestat(&mut guest, 1300);
}

#[task::test]
async fn the_now_flags_read_the_realtime_clock() {
    let mut guest = Guest::new().await;
    guest
        .clock
        .set_realtime(xila::time::RealtimeSample {
            timestamp: xila::time::Timestamp::new(1_700_000_000, 500).unwrap(),
            source: xila::time::ClockSource::Manual,
            resolution: core::time::Duration::from_secs(1),
            accuracy: None,
        })
        .unwrap();
    let fd = guest.file_with("f", b"x");
    assert_eq!(
        guest.call("fd_filestat_set_times", &[i(fd), l(1), l(1), i(ATIM_NOW)]),
        0
    );
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert!((1_700_000_000..1_700_000_100).contains(&access), "{access}");
    assert_ne!(modification, 1);
    assert_eq!(guest.path_set_times(0, "f", 1, 1, MTIM_NOW | ATIM), 0);
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert_eq!(access, 0);
    assert!(
        (1_700_000_000..1_700_000_100).contains(&modification),
        "{modification}"
    );
}

// ---------------------------------------------------------------------------
// Status flags, rights and renumbering
// ---------------------------------------------------------------------------

const APPEND: i32 = 1;
const DSYNC: i32 = 2;
const NONBLOCK: i32 = 4;
const SYNC: i32 = 16;

impl Guest {
    /// `fd_write` of `bytes` at the descriptor's cursor.
    fn write(&mut self, fd: i32, bytes: &[u8]) -> i32 {
        self.put(1500, bytes);
        self.put(1024, &1500u32.to_le_bytes());
        self.put(1028, &(bytes.len() as u32).to_le_bytes());
        self.call("fd_write", &[i(fd), i(1024), i(1), i(1100)])
    }

    fn open_directory(&mut self, path: &str, rights: u32) -> i32 {
        self.open_with(path, DIRECTORY, rights as i64).unwrap()
    }
}

struct FailingDevice(xila::io_error::Kind);

impl xila::file_system::MountOperations for FailingDevice {}
impl xila::file_system::DirectCharacterDevice for FailingDevice {}

impl xila::file_system::DirectBaseOperations for FailingDevice {
    fn read(
        &self,
        _: &mut core::task::Context<'_>,
        _: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        _: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(self.0))
    }
}

#[task::test]
async fn fd_write_preserves_wrapped_filesystem_errnos() {
    use xila::file_system::Path;
    use xila::io_error::Kind as Io;

    let mut guest = Guest::new().await;
    for (index, (source, expected)) in [
        (Io::BadDescriptor, 8), // BADF
        (Io::InvalidPath, 28),  // INVAL
        (Io::InvalidFlags, 28),
        (Io::SystemFileLimit, 41),  // NFILE
        (Io::ProcessFileLimit, 33), // MFILE
        (Io::OutOfMemory, 48),      // NOMEM
        (Io::NoSpace, 51),          // NOSPC
        (Io::InputOutput, 29),      // IO
        (Io::WouldBlock, 6),        // AGAIN: retry after readiness
        (Io::ResourceBusy, 10),     // BUSY: administrative, do not retry
        (Io::SymlinkLoop, 32),      // LOOP
        (Io::TimedOut, 73),         // TIMEDOUT
        (Io::StaleHandle, 72),      // STALE: reopen, not a retry
        (Io::CrossDevice, 75),      // XDEV
        (Io::PathEscapesRoot, 76),  // NOTCAPABLE
        (Io::Unsupported, 58),      // NOTSUP
        (Io::NotImplemented, 52),   // NOSYS
        (Io::BrokenPipe, 64),       // PIPE
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("device-{index}");
        let path = format!("/sandbox/{name}");
        guest
            .vfs
            .mount_character_device(guest.task, Path::from_str(&path), FailingDevice(source))
            .await
            .unwrap();
        let fd = guest.open(&name, WRITE).unwrap();
        assert_eq!(guest.write(fd, b"x"), expected, "{source:?}");
        assert_eq!(guest.call("fd_close", &[i(fd)]), 0);
    }
}

#[task::test]
async fn path_operations_on_a_mount_point_or_its_ancestor_report_busy_not_try_again() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "parent"), 0);
    assert_eq!(
        guest.with_path("path_create_directory", ROOT, "parent/mounted"),
        0
    );
    let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
    let file_system =
        xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
            .unwrap();
    guest
        .vfs
        .mount_file_system(file_system, "/sandbox/parent/mounted", guest.task)
        .await
        .unwrap();
    let busy = errno(Error::Busy);
    assert_eq!(busy, 10); // BUSY, never AGAIN (6): a retry loop would spin forever
    for path in ["parent/mounted", "parent"] {
        assert_eq!(guest.rename(path, "elsewhere"), busy, "rename {path}");
        assert_eq!(
            guest.with_path("path_remove_directory", ROOT, path),
            busy,
            "remove {path}"
        );
    }
}

#[task::test]
async fn path_open_reports_invalid_append_access_as_inval() {
    let mut guest = Guest::new().await;
    guest.create("file");
    let [pointer, length] = guest.text(0, "file");
    assert_eq!(
        guest.call(
            "path_open",
            &[
                i(ROOT),
                i(0),
                pointer,
                length,
                i(0),
                l(READ),
                l(0),
                i(APPEND),
                i(1100)
            ],
        ),
        28, // INVAL
    );
}

#[task::test]
async fn fd_fdstat_set_flags_changes_append_and_nonblocking() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"abc");
    assert_eq!(guest.fdstat(fd).unwrap().1, 0);
    assert_eq!(guest.call("fd_fdstat_set_flags", &[i(fd), i(APPEND)]), 0);
    assert_eq!(guest.fdstat(fd).unwrap().1, APPEND as u16);
    // The cursor is at 0, but an append-mode write goes to the end.
    assert_eq!(guest.write(fd, b"Z"), 0);
    assert_eq!(guest.pread(fd, 0, 8).unwrap(), b"abcZ");
    assert_eq!(
        guest.call("fd_fdstat_set_flags", &[i(fd), i(APPEND | NONBLOCK)]),
        0
    );
    assert_eq!(guest.fdstat(fd).unwrap().1, (APPEND | NONBLOCK) as u16);
    // The flags replace the previous set.
    assert_eq!(guest.call("fd_fdstat_set_flags", &[i(fd), i(NONBLOCK)]), 0);
    assert_eq!(guest.fdstat(fd).unwrap().1, NONBLOCK as u16);
    assert_eq!(guest.call("fd_fdstat_set_flags", &[i(fd), i(0)]), 0);
    assert_eq!(guest.fdstat(fd).unwrap().1, 0);
    assert_eq!(guest.call("fd_seek", &[i(fd), l(0), i(0), i(1100)]), 0);
    assert_eq!(guest.write(fd, b"Y"), 0);
    assert_eq!(guest.pread(fd, 0, 8).unwrap(), b"YbcZ");
}

#[task::test]
async fn fd_fdstat_set_flags_rejects_what_it_cannot_honour() {
    let mut guest = Guest::new().await;
    let fd = guest.create("f");
    for flags in [DSYNC, 8, SYNC, APPEND | SYNC] {
        assert_eq!(
            guest.call("fd_fdstat_set_flags", &[i(fd), i(flags)]),
            errno(Error::Notsup),
            "{flags}"
        );
    }
    for flags in [32, -1, 1 << 16] {
        assert_eq!(
            guest.call("fd_fdstat_set_flags", &[i(fd), i(flags)]),
            errno(Error::Inval),
            "{flags}"
        );
    }
    assert_eq!(guest.fdstat(fd).unwrap().1, 0);
    assert_eq!(
        guest.call("fd_fdstat_set_flags", &[i(ROOT), i(0)]),
        errno(Error::Isdir)
    );
    assert_eq!(
        guest.call("fd_fdstat_set_flags", &[i(99), i(0)]),
        errno(Error::Badf)
    );
}

#[task::test]
async fn path_open_grants_only_the_requested_rights() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.fdstat(ROOT).unwrap(), (3, 0, u64::MAX, u64::MAX));
    let fd = guest.open_with("f", CREATE, WRITE).unwrap();
    assert_eq!(guest.fdstat(fd), Ok((4, 0, WRITE as u64, 0)));
    assert_eq!(guest.write(fd, b"data"), 0);
    assert_eq!(
        guest.call("fd_filestat_get", &[i(fd), i(1300)]),
        errno(Error::Notcapable)
    );

    let empty = guest.open("f", 1 << 63).unwrap();
    assert_eq!(guest.fdstat(empty), Ok((4, 0, 0, 0)));
}

#[task::test]
async fn a_name_can_have_a_space_and_punctuation() {
    const NAME: &str = "a b:*?\"<>|";
    let mut guest = Guest::new().await;
    let fd = guest.open_with(NAME, CREATE, WRITE).unwrap();
    assert_eq!(guest.write(fd, b"data"), 0);
    guest.open(NAME, READ).unwrap();
}

#[task::test]
async fn path_open_drops_reserved_rights_bits() {
    let mut guest = Guest::new().await;
    let fd = guest
        .open_with(
            "f",
            CREATE,
            WRITE | i64::from(right::POLL_FD_READWRITE) | (1 << 29),
        )
        .unwrap();
    assert_eq!(guest.fdstat(fd), Ok((4, 0, (WRITE | (1 << 27)) as u64, 0)));
}

#[task::test]
async fn path_open_checks_parent_ceiling_before_creating_or_truncating() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    let base = (right::PATH_OPEN | right::PATH_CREATE_FILE | right::PATH_FILESTAT_SET_SIZE) as i64;
    let directory = guest
        .open_at(ROOT, FOLLOW, "sub", DIRECTORY, (base, READ))
        .unwrap();
    guest.file_with("sub/existing", b"keep");

    assert_eq!(
        guest.open_at(directory, FOLLOW, "new", CREATE | TRUNCATE, (WRITE, 0)),
        Err(errno(Error::Notcapable))
    );
    assert!(!guest.exists("sub/new").await);
    assert_eq!(
        guest.open_at(
            directory,
            FOLLOW,
            "existing",
            CREATE | TRUNCATE,
            (READ, WRITE)
        ),
        Err(errno(Error::Notcapable))
    );
    assert_eq!(guest.contents("sub/existing").await, b"keep");
}

#[task::test]
async fn path_open_drops_file_only_base_rights_on_directories() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    let base = right::PATH_OPEN
        | right::FD_READDIR
        | right::FD_FILESTAT_GET
        | right::FD_FILESTAT_SET_TIMES
        | right::FD_SYNC
        | right::FD_DATASYNC;
    let requested = base as i64 | READ | WRITE | SEEK | (1 << 22);
    let directory = guest
        .open_at(ROOT, FOLLOW, "sub", DIRECTORY, (requested, READ | WRITE))
        .unwrap();
    assert_eq!(
        guest.fdstat(directory),
        Ok((3, 0, base as u64, (READ | WRITE) as u64))
    );
}

#[task::test]
async fn path_open_rejects_synchronization_flags_before_creating() {
    // `ENOTSUP`, as `fd_fdstat_set_flags` (xila-project/applications#341).
    let mut guest = Guest::new().await;
    for flag in [DSYNC, 8, SYNC] {
        let [pointer, length] = guest.text(0, "new");
        assert_eq!(
            guest.call(
                "path_open",
                &[
                    i(ROOT),
                    i(FOLLOW),
                    pointer,
                    length,
                    i(CREATE),
                    l(WRITE),
                    l(0),
                    i(flag),
                    i(8000)
                ]
            ),
            errno(Error::Notsup)
        );
    }
    assert!(!guest.exists("new").await);
}

#[task::test]
async fn dropped_rights_are_reported_and_enforced_and_cannot_be_regained() {
    let mut guest = Guest::new().await;
    let fd = guest.file_with("f", b"data");
    let (filetype, _, base, inheriting) = guest.fdstat(fd).unwrap();
    assert_eq!(
        (filetype, base, inheriting),
        (4, TEST_FILE_RIGHTS as u64, 0)
    );

    let kept = READ | (1 << 2) | (1 << 5) | (1 << 21); // read, seek, tell, filestat_get
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(fd), l(kept), l(0)]),
        0
    );
    let (_, _, base, inheriting) = guest.fdstat(fd).unwrap();
    assert_eq!((base, inheriting), (kept as u64, 0));

    assert_eq!(guest.pread(fd, 0, 4).unwrap(), b"data");
    assert_eq!(guest.tell(fd), Ok(0));
    assert_eq!(guest.pwrite(fd, 0, b"x"), Err(errno(Error::Notcapable)));
    assert_eq!(guest.write(fd, b"x"), errno(Error::Notcapable));
    assert_eq!(
        guest.call("fd_filestat_set_size", &[i(fd), l(0)]),
        errno(Error::Notcapable)
    );
    assert_eq!(guest.call("fd_sync", &[i(fd)]), errno(Error::Notcapable));
    assert_eq!(
        guest.call("fd_datasync", &[i(fd)]),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.call("fd_advise", &[i(fd), l(0), l(0), i(0)]),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.call("fd_allocate", &[i(fd), l(0), l(1)]),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.call("fd_filestat_set_times", &[i(fd), l(0), l(0), i(ATIM)]),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.call("fd_fdstat_set_flags", &[i(fd), i(0)]),
        errno(Error::Notcapable)
    );
    assert_eq!(guest.size_of(fd), 4);
    // Seeking needs FD_SEEK, except that learning the position needs only FD_TELL.
    assert_eq!(guest.call("fd_seek", &[i(fd), l(1), i(0), i(1100)]), 0);
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(fd), l(READ | (1 << 5)), l(0)]),
        0
    );
    assert_eq!(
        guest.call("fd_seek", &[i(fd), l(1), i(0), i(1100)]),
        errno(Error::Notcapable)
    );
    assert_eq!(guest.call("fd_seek", &[i(fd), l(0), i(1), i(1100)]), 0);
    // Rights can only shrink.
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(fd), l(READ | WRITE), l(0)]),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(fd), l(READ), l(1)]),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(99), l(0), l(0)]),
        errno(Error::Badf)
    );
    // Other descriptors of the same file are unaffected.
    let other = guest.open("f", READ | WRITE).unwrap();
    assert_eq!(guest.fdstat(other).unwrap().2, (READ | WRITE) as u64);
}

#[task::test]
async fn a_directory_with_reduced_rights_limits_what_it_opens_and_does() {
    let mut guest = Guest::new().await;
    File::write_to_path(guest.vfs, guest.task, "/sandbox/f", b"data")
        .await
        .unwrap();
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    let directory_rights = (right::PATH_OPEN | right::FD_READDIR) as i64;
    let directory = guest
        .open_at(
            ROOT,
            FOLLOW,
            "sub",
            DIRECTORY,
            (directory_rights, READ | WRITE | SEEK),
        )
        .unwrap();
    assert_eq!(
        guest.call(
            "fd_fdstat_set_rights",
            &[i(directory), l(directory_rights), l(READ | SEEK)]
        ),
        0
    );
    assert_eq!(
        guest.with_path("path_create_directory", directory, "x"),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.with_path("path_unlink_file", directory, "x"),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.with_path("path_remove_directory", directory, "x"),
        errno(Error::Notcapable)
    );
    assert_eq!(
        guest.call(
            "path_filestat_get",
            &[i(directory), i(0), i(4096), i(1), i(1300)]
        ),
        errno(Error::Notcapable)
    );
    File::write_to_path(guest.vfs, guest.task, "/sandbox/sub/f", b"data")
        .await
        .unwrap();
    let child = guest
        .open_at(directory, FOLLOW, "f", 0, (READ | SEEK, READ))
        .unwrap();
    assert_eq!(
        guest.fdstat(child),
        Ok((4, 0, (READ | SEEK) as u64, READ as u64))
    );
    assert_eq!(guest.pread(child, 0, 4).unwrap(), b"data");
    assert_eq!(guest.pwrite(child, 0, b"x"), Err(errno(Error::Notcapable)));
    // Creating needs PATH_CREATE_FILE, which this directory lacks.
    assert_eq!(
        guest.open_at(directory, FOLLOW, "new", CREATE, (READ, 0)),
        Err(errno(Error::Notcapable))
    );
    assert!(!guest.exists("sub/new").await);
}

#[task::test]
async fn fd_renumber_replaces_the_target_and_moves_rights() {
    let mut guest = Guest::new().await;
    let first = guest.file_with("a", b"aaa");
    let second = guest.file_with("b", b"bbb");
    assert_eq!(
        guest.call(
            "fd_fdstat_set_rights",
            &[i(first), l(READ | (1 << 2)), l(0)]
        ),
        0
    );
    assert_eq!(guest.call("fd_renumber", &[i(first), i(second)]), 0);
    // `first` is gone, `second` is now the old `first`: same file, same reduced rights.
    assert_eq!(guest.tell(first), Err(errno(Error::Badf)));
    assert_eq!(guest.pread(second, 0, 3).unwrap(), b"aaa");
    assert_eq!(guest.fdstat(second).unwrap().2, (READ | (1 << 2)) as u64);
    // Neither descriptor has to be anything in particular; both must be open.
    assert_eq!(guest.call("fd_renumber", &[i(second), i(second)]), 0);
    assert_eq!(
        guest.call("fd_renumber", &[i(second), i(77)]),
        errno(Error::Badf)
    );
    assert_eq!(
        guest.call("fd_renumber", &[i(99), i(second)]),
        errno(Error::Badf)
    );
    assert_eq!(
        guest.call("fd_renumber", &[i(-1), i(second)]),
        errno(Error::Badf)
    );
    assert_eq!(guest.pread(second, 0, 3).unwrap(), b"aaa");
    // The replacement also carries its own rights.
    let third = guest.file_with("c", b"ccc");
    assert_eq!(guest.call("fd_renumber", &[i(third), i(second)]), 0);
    assert_eq!(guest.fdstat(second).unwrap().2, TEST_FILE_RIGHTS as u64);
    // New descriptors never collide with a renumbered one.
    let fresh = guest.create("d");
    assert!(![first, second, third, ROOT, 1].contains(&fresh));
    assert_eq!(guest.pread(second, 0, 3).unwrap(), b"ccc");
}

#[task::test]
async fn a_renumbered_preopen_stays_a_confined_preopen() {
    let mut guest = Guest::new().await;
    let file = guest.create("f");
    let prestat = |guest: &mut Guest, fd: i32| match guest.call("fd_prestat_get", &[i(fd), i(1100)])
    {
        0 => Ok(guest.u32_at(1104)),
        error => Err(error),
    };
    assert_eq!(prestat(&mut guest, ROOT), Ok(1));
    // Moving the preopen to another descriptor moves its name and its confinement.
    assert_eq!(guest.call("fd_renumber", &[i(ROOT), i(file)]), 0);
    assert_eq!(prestat(&mut guest, ROOT), Err(errno(Error::Badf)));
    assert_eq!(prestat(&mut guest, file), Ok(1));
    assert_eq!(
        guest.call("fd_prestat_dir_name", &[i(file), i(1100), i(1)]),
        0
    );
    assert_eq!(guest.get(1100, 1), b"/");
    assert_eq!(
        guest.with_path("path_create_directory", ROOT, "x"),
        errno(Error::Badf)
    );
    assert_eq!(guest.with_path("path_create_directory", file, "x"), 0);
    assert_eq!(
        guest.with_path("path_create_directory", file, "absolute/x"),
        errno(Error::Noent)
    );
    assert_eq!(
        guest.with_path("path_create_directory", file, "../x"),
        errno(Error::Notcapable)
    );
    assert!(guest.exists("x").await);
    assert!(
        guest
            .vfs
            .get_statistics_for_task(guest.task, &"/x")
            .await
            .is_err()
    );
}

#[task::test]
async fn renumbering_over_a_preopen_closes_it_and_ends_its_preopen_status() {
    let mut guest = Guest::new().await;
    let file = guest.file_with("f", b"data");
    assert_eq!(guest.call("fd_renumber", &[i(file), i(ROOT)]), 0);
    assert_eq!(
        guest.call("fd_prestat_get", &[i(ROOT), i(1100)]),
        errno(Error::Badf)
    );
    assert_eq!(guest.pread(ROOT, 0, 4).unwrap(), b"data");
    assert_eq!(
        guest.with_path("path_create_directory", ROOT, "x"),
        errno(Error::Notcapable)
    );
    assert_eq!(guest.pread(file, 0, 4), Err(errno(Error::Badf)));
}

// ---------------------------------------------------------------------------
// Path operations stay beneath their preopen
// ---------------------------------------------------------------------------

impl Guest {
    /// A sandbox with links that lead outside it, and something worth escaping to.
    async fn with_escape_routes() -> Self {
        let guest = Self::new().await;
        for (target, link) in [
            ("/outside", "/sandbox/absolute"),
            ("../outside", "/sandbox/parent"),
            ("absolute", "/sandbox/chain"),
        ] {
            guest
                .vfs
                .create_symlink(
                    guest.task,
                    xila::file_system::Path::new(target),
                    xila::file_system::Path::new(link),
                )
                .await
                .unwrap();
        }
        guest
    }

    /// Everything outside the sandbox is exactly as it was created.
    async fn assert_outside_untouched(&self) {
        let mut entries = Vec::new();
        let mut directory = SynchronousDirectory::open(self.vfs, self.task, "/outside").unwrap();
        while let Some(entry) = directory.read().unwrap() {
            entries.push(entry.name.to_string());
        }
        entries.sort();
        assert_eq!(entries, [".", "..", "secret"]);
        let statistics = self
            .vfs
            .get_statistics_for_task(self.task, &"/outside/secret")
            .await
            .unwrap();
        assert_eq!(statistics.size, 6);
    }

    /// Create a file of the sandbox from the host side (closed again at once).
    async fn seed(&self, name: &str, bytes: &[u8]) {
        File::write_to_path(
            self.vfs,
            self.task,
            format!("/sandbox/{name}").as_str(),
            bytes,
        )
        .await
        .unwrap();
    }
}

#[task::test]
async fn path_rename_moves_replaces_and_renames_links_themselves() {
    let mut guest = Guest::with_escape_routes().await;
    guest.seed("a", b"first").await;
    assert_eq!(guest.rename("a", "b"), 0);
    assert!(!guest.exists("a").await);
    assert_eq!(guest.contents("b").await, b"first");
    // A file replaces an existing file.
    guest.seed("c", b"second").await;
    assert_eq!(guest.rename("b", "c"), 0);
    assert!(!guest.exists("b").await);
    assert_eq!(guest.contents("c").await, b"first");
    // Directories move with their contents, also between directory descriptors.
    assert_eq!(guest.with_path("path_create_directory", ROOT, "d"), 0);
    assert_eq!(guest.with_path("path_create_directory", ROOT, "e"), 0);
    guest.seed("d/x", b"inside").await;
    let directory = guest.open_directory("d", right::PATH_RENAME_SOURCE);
    let other = guest.open_directory("e", right::PATH_RENAME_TARGET);
    let [from, from_length] = guest.text(0, "x");
    let [to, to_length] = guest.text(1, "y");
    assert_eq!(
        guest.call(
            "path_rename",
            &[i(directory), from, from_length, i(other), to, to_length]
        ),
        0
    );
    assert_eq!(guest.contents("e/y").await, b"inside");
    assert_eq!(guest.rename("e", "f"), 0);
    assert_eq!(guest.contents("f/y").await, b"inside");
    // A link is renamed, not what it points to.
    assert_eq!(guest.rename("chain", "moved"), 0);
    assert!(!guest.exists("chain").await);
    assert!(
        guest
            .vfs
            .get_link_statistics(&"/sandbox/moved")
            .await
            .is_ok()
    );
    // Renaming onto itself changes nothing.
    assert_eq!(guest.rename("c", "c"), 0);
    assert_eq!(guest.contents("c").await, b"first");
    assert_eq!(guest.rename("f", "f"), 0);
    assert_eq!(guest.contents("f/y").await, b"inside");
    // Missing source.
    assert_eq!(guest.rename("missing", "z"), errno(Error::Noent));
    assert_eq!(guest.rename("", "z"), errno(Error::Noent));
    guest.assert_outside_untouched().await;
}

#[task::test]
async fn path_rename_cannot_move_the_preopen_or_a_directory_into_itself() {
    let mut guest = Guest::new().await;
    guest.seed("a", b"data").await;
    for (from, to) in [
        (".", "x"),
        ("a", "."),
        ("./", "x"),
        ("a", "/"),
        ("a", "sub/.."),
    ] {
        let status = guest.rename(from, to);
        assert!(
            [errno(Error::Busy), errno(Error::Notcapable)].contains(&status),
            "{from} -> {to}: {status}"
        );
    }
    assert!(guest.exists("a").await);
    assert_eq!(guest.with_path("path_create_directory", ROOT, "d"), 0);
    assert_eq!(guest.with_path("path_create_directory", ROOT, "d/c"), 0);
    assert_eq!(guest.rename("d", "d/c/moved"), errno(Error::Inval));
    assert!(guest.exists("d/c").await);
}

#[task::test]
async fn path_rename_cannot_reach_through_links_or_parents() {
    let mut guest = Guest::with_escape_routes().await;
    guest.seed("a", b"data").await;
    let escape = errno(Error::Notcapable);
    for (from, to) in [
        ("absolute/secret", "stolen"),
        ("parent/secret", "stolen"),
        // The move of a link that leaves the sandbox.
        ("absolute", "stolen"),
        ("parent", "stolen"),
        ("chain/secret", "stolen"),
        ("../outside/secret", "stolen"),
        ("a", "absolute/planted"),
        ("a", "parent/planted"),
        ("a", "chain/planted"),
        ("a", "../planted"),
        ("a", "sub/../../planted"),
    ] {
        assert_eq!(guest.rename(from, to), escape, "{from} -> {to}");
    }
    assert!(guest.exists("a").await);
    assert!(!guest.exists("stolen").await);
    // A directory descriptor opened through a link keeps the original confinement.
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    guest.symlink("sub", "inside");
    let inside = guest.open_directory(
        "inside",
        right::PATH_CREATE_DIRECTORY | right::PATH_RENAME_SOURCE,
    );
    assert_eq!(
        guest.with_path("path_create_directory", inside, "../planted"),
        escape
    );
    let [from, from_length] = guest.text(0, "../a");
    let [to, to_length] = guest.text(1, "moved");
    assert_eq!(
        guest.call(
            "path_rename",
            &[i(inside), from, from_length, i(ROOT), to, to_length]
        ),
        escape
    );
    guest.assert_outside_untouched().await;
}

#[task::test]
async fn path_remove_directory_removes_only_empty_directories() {
    let mut guest = Guest::with_escape_routes().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "d"), 0);
    guest.seed("d/x", b"data").await;
    guest.seed("file", b"data").await;
    let remove =
        |guest: &mut Guest, path: &str| guest.with_path("path_remove_directory", ROOT, path);
    assert_eq!(remove(&mut guest, "d"), errno(Error::Notempty));
    assert_eq!(remove(&mut guest, "file"), errno(Error::Notdir));
    assert_eq!(remove(&mut guest, "missing"), errno(Error::Noent));
    assert_eq!(remove(&mut guest, ""), errno(Error::Noent));
    // A link is not a directory, even one that points at a directory.
    assert_eq!(remove(&mut guest, "absolute"), errno(Error::Notdir));
    assert!(
        guest
            .vfs
            .get_link_statistics(&"/sandbox/absolute")
            .await
            .is_ok()
    );
    assert_eq!(guest.with_path("path_unlink_file", ROOT, "d/x"), 0);
    assert_eq!(remove(&mut guest, "d"), 0);
    assert!(!guest.exists("d").await);
    // The preopen itself, and everything outside it, is out of reach.
    for path in [".", "./", "/", "d/.."] {
        let status = remove(&mut guest, path);
        assert!(
            [errno(Error::Inval), errno(Error::Notcapable)].contains(&status),
            "{path}: {status}"
        );
    }
    for path in [
        "absolute/x",
        "parent/x",
        "chain/x",
        "../outside",
        "sub/../../outside",
    ] {
        assert_eq!(remove(&mut guest, path), errno(Error::Notcapable), "{path}");
    }
    assert!(guest.exists("").await);
    guest.assert_outside_untouched().await;
    assert_eq!(
        guest.with_path("path_remove_directory", 99, "x"),
        errno(Error::Badf)
    );
    assert_eq!(
        guest.with_path("path_remove_directory", 1, "x"),
        errno(Error::Notdir)
    );
}

#[task::test]
async fn path_link_checks_everything_and_reports_that_hard_links_are_unsupported() {
    let mut guest = Guest::with_escape_routes().await;
    guest.seed("a", b"data").await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "d"), 0);
    // A well-formed request fails because the file system has no hard links.
    assert_eq!(guest.link(1, "a", "b"), errno(Error::Notsup));
    assert_eq!(guest.link(0, "a", "b"), errno(Error::Notsup));
    assert!(!guest.exists("b").await);
    // Everything that can be wrong with the request is reported first.
    assert_eq!(guest.link(1, "missing", "b"), errno(Error::Noent));
    assert_eq!(guest.link(1, "a", "d"), errno(Error::Exist));
    assert_eq!(guest.link(1, "a", "a"), errno(Error::Exist));
    assert_eq!(guest.link(1, "d", "b"), errno(Error::Perm));
    assert_eq!(guest.link(2, "a", "b"), errno(Error::Inval));
    assert_eq!(guest.link(-1, "a", "b"), errno(Error::Inval));
    assert_eq!(guest.link(1, "", "b"), errno(Error::Noent));
    assert_eq!(guest.link(1, "a", ""), errno(Error::Noent));
    for (from, to) in [
        ("absolute/secret", "b"),
        ("parent/secret", "b"),
        ("../outside/secret", "b"),
        ("a", "absolute/b"),
        ("a", "parent/b"),
        ("a", "../b"),
        ("a", "d/../../b"),
    ] {
        assert_eq!(
            guest.link(1, from, to),
            errno(Error::Notcapable),
            "{from} -> {to}"
        );
    }
    // Following the final link of the source leaves the preopen. A second name for the link itself
    // is a move of the link, which is refused like a rename.
    for link in ["absolute", "parent"] {
        assert_eq!(guest.link(1, link, "b"), errno(Error::Notcapable));
        assert_eq!(guest.link(0, link, "b"), errno(Error::Notcapable));
    }
    let [pointer, length] = guest.text(0, "a");
    let [other, other_length] = guest.text(1, "b");
    assert_eq!(
        guest.call(
            "path_link",
            &[i(99), i(1), pointer, length, i(ROOT), other, other_length]
        ),
        errno(Error::Badf)
    );
    assert_eq!(
        guest.call(
            "path_link",
            &[i(ROOT), i(1), pointer, length, i(99), other, other_length]
        ),
        errno(Error::Badf)
    );
    guest.assert_outside_untouched().await;
}

#[task::test]
async fn path_filestat_set_times_follows_links_only_when_asked_and_stays_beneath() {
    let mut guest = Guest::with_escape_routes().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    guest.seed("f", b"data").await;
    guest.symlink("sub", "inside");
    assert_eq!(
        guest.path_set_times(1, "f", 100 * SECOND, 200 * SECOND, ATIM | MTIM),
        0
    );
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert_eq!((access, modification), (100, 200));
    // With SYMLINK_FOLLOW the target changes; without it the link does.
    assert_eq!(
        guest.path_set_times(1, "inside", 300 * SECOND, 400 * SECOND, ATIM | MTIM),
        0
    );
    let (_, access, modification) = guest.stat("sub").await.unwrap();
    assert_eq!((access, modification), (300, 400));
    assert_eq!(
        guest.path_set_times(0, "inside", 500 * SECOND, 600 * SECOND, ATIM | MTIM),
        0
    );
    let (_, access, modification) = guest.stat("sub").await.unwrap();
    assert_eq!((access, modification), (300, 400));
    let link = guest
        .vfs
        .get_link_statistics(&"/sandbox/inside")
        .await
        .unwrap();
    assert_eq!(
        (link.access.as_u64(), link.modification.as_u64()),
        (500, 600)
    );
    // Only one field.
    assert_eq!(guest.path_set_times(1, "f", 1, 700 * SECOND, MTIM), 0);
    let (_, access, modification) = guest.stat("f").await.unwrap();
    assert_eq!((access, modification), (100, 700));
    // The preopen itself can be addressed as ".".
    assert_eq!(
        guest.path_set_times(1, ".", 800 * SECOND, 900 * SECOND, ATIM | MTIM),
        0
    );
    let (_, access, modification) = guest.stat("").await.unwrap();
    assert_eq!((access, modification), (800, 900));
    // Argument errors, before anything is touched.
    for flags in [ATIM | ATIM_NOW, MTIM | MTIM_NOW, 16] {
        assert_eq!(
            guest.path_set_times(1, "f", 1, 1, flags),
            errno(Error::Inval)
        );
    }
    assert_eq!(
        guest.path_set_times(2, "f", 1, 1, ATIM),
        errno(Error::Inval)
    );
    assert_eq!(
        guest.path_set_times(1, "missing", 1, 1, ATIM),
        errno(Error::Noent)
    );
    // No flags still has to name something that exists.
    assert_eq!(guest.path_set_times(1, "f", 1, 1, 0), 0);
    assert_eq!(
        guest.path_set_times(1, "missing", 1, 1, 0),
        errno(Error::Noent)
    );
    assert_eq!(guest.path_set_times(1, "", 1, 1, ATIM), errno(Error::Noent));
    assert_eq!(guest.stat("f").await.unwrap().1, 100);
}

#[task::test]
async fn path_filestat_set_times_cannot_reach_outside_the_preopen() {
    let mut guest = Guest::with_escape_routes().await;
    let before = guest
        .vfs
        .get_statistics_for_task(guest.task, &"/outside/secret")
        .await
        .unwrap();
    let escape = errno(Error::Notcapable);
    for path in [
        "absolute/secret",
        "parent/secret",
        "chain/secret",
        "../outside/secret",
        "../outside",
        "sub/../../outside",
    ] {
        assert_eq!(
            guest.path_set_times(1, path, 7 * SECOND, 7 * SECOND, ATIM | MTIM),
            escape,
            "{path}"
        );
    }
    // Following a link that leads out is an escape; the link itself is inside.
    for link in ["absolute", "parent", "chain"] {
        assert_eq!(
            guest.path_set_times(1, link, 7 * SECOND, 7 * SECOND, ATIM | MTIM),
            escape,
            "follow {link}"
        );
        assert_eq!(
            guest.path_set_times(0, link, 7 * SECOND, 7 * SECOND, ATIM | MTIM),
            0,
            "no follow {link}"
        );
    }
    let after = guest
        .vfs
        .get_statistics_for_task(guest.task, &"/outside/secret")
        .await
        .unwrap();
    assert_eq!(
        (after.access, after.modification),
        (before.access, before.modification)
    );
    let outside = guest
        .vfs
        .get_statistics_for_task(guest.task, &"/outside")
        .await
        .unwrap();
    assert_ne!(outside.modification.as_u64(), 7);
    // Descriptors of directories obey the same confinement.
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    let sub = guest.open_directory(
        "sub",
        right::PATH_FILESTAT_SET_TIMES | right::FD_FILESTAT_SET_TIMES,
    );
    let [pointer, length] = guest.text(0, "../../outside");
    assert_eq!(
        guest.call(
            "path_filestat_set_times",
            &[i(sub), i(1), pointer, length, l(1), l(1), i(ATIM)]
        ),
        escape
    );
    // A directory descriptor changes its own times.
    assert_eq!(
        guest.call(
            "fd_filestat_set_times",
            &[i(sub), l(11 * SECOND), l(12 * SECOND), i(ATIM | MTIM)]
        ),
        0
    );
    let (_, access, modification) = guest.stat("sub").await.unwrap();
    assert_eq!((access, modification), (11, 12));
    assert_eq!(
        guest.call(
            "fd_filestat_set_times",
            &[i(ROOT), l(21 * SECOND), l(1), i(ATIM)]
        ),
        0
    );
    assert_eq!(guest.stat("").await.unwrap().1, 21);
}

#[task::test]
async fn proc_raise_follows_the_default_disposition_of_each_signal() {
    let mut guest = Guest::new().await;
    for signal in [0, 31, 99, -1] {
        assert_eq!(
            guest.call("proc_raise", &[i(signal)]),
            errno(Error::Inval),
            "{signal}"
        );
    }
    // chld, cont, urg, winch: ignored by default.
    for signal in [16, 17, 22, 27] {
        assert_eq!(guest.call("proc_raise", &[i(signal)]), 0, "{signal}");
    }
    // stop, tstp, ttin, ttou: no job control to suspend or resume the guest.
    for signal in [18, 19, 20, 21] {
        assert_eq!(
            guest.call("proc_raise", &[i(signal)]),
            errno(Error::Notsup),
            "{signal}"
        );
    }
    assert_eq!(guest.backend.wasi().exit_code, None);
    // Everything else ends the guest, with the status a shell reports for a signalled child.
    for (signal, status) in [(15, 143), (6, 134), (9, 137), (2, 130), (30, 158)] {
        let mut guest = Guest::new().await;
        assert!(
            guest.try_call("proc_raise", &[i(signal)]).is_err(),
            "{signal}"
        );
        assert_eq!(guest.backend.wasi().exit_code, Some(status), "{signal}");
    }
}

#[task::test]
async fn socket_imports_fail_cleanly_because_no_socket_is_preopened() {
    let mut guest = Guest::new().await;
    let file = guest.create("f");
    let calls: [(&str, usize); 4] = [
        ("sock_accept", 3),
        ("sock_recv", 6),
        ("sock_send", 5),
        ("sock_shutdown", 2),
    ];
    for (name, arity) in calls {
        let call = |guest: &mut Guest, fd: i32| {
            let mut arguments = alloc::vec![i(fd)];
            // Garbage in every other argument must be neither dereferenced nor rejected first.
            arguments.extend((1..arity).map(|_| i(-1)));
            guest.call(name, &arguments)
        };
        assert_eq!(call(&mut guest, 99), errno(Error::Badf), "{name}");
        assert_eq!(call(&mut guest, -1), errno(Error::Badf), "{name}");
        for descriptor in [file, ROOT, 1] {
            assert_eq!(
                call(&mut guest, descriptor),
                errno(Error::Notsock),
                "{name} {descriptor}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// path_open looks the final component up once, honouring SYMLINK_FOLLOW
// ---------------------------------------------------------------------------

impl Guest {
    /// Read a whole small file opened through `path` with `lookup`.
    fn read_through(&mut self, lookup: i32, path: &str) -> Result<Vec<u8>, i32> {
        let fd = self.open_lookup(lookup, path, 0, READ | SEEK)?;
        let bytes = self.pread(fd, 0, 64);
        assert_eq!(self.call("fd_close", &[i(fd)]), 0);
        bytes
    }

    /// Open `path` as a directory with `lookup` and close it again.
    fn open_directory_through(&mut self, lookup: i32, path: &str) -> Result<(), i32> {
        let fd = self.open_lookup(lookup, path, DIRECTORY, 0)?;
        assert_eq!(self.call("fd_close", &[i(fd)]), 0);
        Ok(())
    }
}

#[task::test]
async fn path_open_follows_a_final_link_only_with_symlink_follow() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    guest.seed("data", b"hello").await;
    guest.seed("sub/inner", b"inner").await;
    guest.symlink("data", "file_link");
    guest.symlink("sub", "directory_link");
    guest.symlink("missing", "dangling");
    let looping = errno(Error::Loop);

    // With SYMLINK_FOLLOW the final link is followed, to a file or a directory.
    assert_eq!(
        guest.read_through(FOLLOW, "file_link"),
        Ok(b"hello".to_vec())
    );
    assert_eq!(
        guest.open_directory_through(FOLLOW, "directory_link"),
        Ok(())
    );
    assert_eq!(
        guest.read_through(FOLLOW, "dangling"),
        Err(errno(Error::Noent))
    );

    // Without it, a final link is never opened, whatever it points to and
    // whatever the open flags ask for.
    for link in ["file_link", "directory_link", "dangling"] {
        // `CREATE | DIRECTORY` is `EINVAL` before any lookup, see
        // `path_open_decodes_every_flag_before_opening`.
        for oflags in [0, CREATE, CREATE | TRUNCATE, DIRECTORY] {
            assert_eq!(
                guest.open_lookup(NO_FOLLOW, link, oflags, READ | WRITE),
                Err(looping),
                "{link} {oflags}"
            );
        }
        // An exclusive creation finds the link itself already there.
        assert_eq!(
            guest.open_lookup(NO_FOLLOW, link, CREATE | EXCLUSIVE, READ | WRITE),
            Err(errno(Error::Exist)),
            "{link}"
        );
        assert_eq!(
            guest.open_lookup(FOLLOW, link, CREATE | EXCLUSIVE, READ | WRITE),
            Err(errno(Error::Exist)),
            "{link}"
        );
    }
    // Refused opens changed nothing: the target of the dangling link was not
    // created and the file behind the link was not truncated.
    assert!(!guest.exists("missing").await);
    assert_eq!(guest.contents("data").await, b"hello");

    // Only the final component is affected: a link earlier in the path is
    // still followed without SYMLINK_FOLLOW.
    assert_eq!(
        guest.read_through(NO_FOLLOW, "directory_link/inner"),
        Ok(b"inner".to_vec())
    );
    assert_eq!(
        guest.open_directory_through(NO_FOLLOW, "directory_link"),
        Err(looping)
    );

    // Ordinary entries open the same way with or without the flag.
    for lookup in [NO_FOLLOW, FOLLOW] {
        assert_eq!(guest.read_through(lookup, "data"), Ok(b"hello".to_vec()));
        assert_eq!(guest.open_directory_through(lookup, "sub"), Ok(()));
        assert_eq!(
            guest.open_lookup(lookup, "data", DIRECTORY, 0),
            Err(errno(Error::Notdir))
        );
    }

    // Undefined lookup bits are rejected before the path is looked at.
    assert_eq!(
        guest.open_lookup(2, "data", 0, READ),
        Err(errno(Error::Inval))
    );
}

#[task::test]
async fn path_open_follows_chained_links_and_stops_at_loops() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    guest.seed("data", b"hello").await;
    guest.seed("sub/inner", b"inner").await;
    guest.symlink("data", "first");
    guest.symlink("first", "second");
    guest.symlink("second", "third");
    guest.symlink("sub", "directory_first");
    guest.symlink("directory_first", "directory_second");
    // A link to a link in another directory, relative to its own directory.
    // A guest cannot make it.
    let (target, link) = ("../third", "/sandbox/sub/back");
    guest
        .vfs
        .create_symlink(
            guest.task,
            xila::file_system::Path::new(target),
            xila::file_system::Path::new(link),
        )
        .await
        .unwrap();

    // Every link of a chain is followed with SYMLINK_FOLLOW.
    for link in ["first", "second", "third", "sub/back"] {
        assert_eq!(
            guest.read_through(FOLLOW, link),
            Ok(b"hello".to_vec()),
            "{link}"
        );
        // Without it the final link is not followed, even to another link.
        assert_eq!(
            guest.read_through(NO_FOLLOW, link),
            Err(errno(Error::Loop)),
            "{link}"
        );
    }
    assert_eq!(
        guest.open_directory_through(FOLLOW, "directory_second"),
        Ok(())
    );
    assert_eq!(
        guest.open_directory_through(NO_FOLLOW, "directory_second"),
        Err(errno(Error::Loop))
    );
    // A chain earlier in the path is followed either way.
    for lookup in [NO_FOLLOW, FOLLOW] {
        assert_eq!(
            guest.read_through(lookup, "directory_second/inner"),
            Ok(b"inner".to_vec())
        );
    }

    // Cycles and over-long chains end in ELOOP instead of being followed forever.
    guest.symlink("cycle_b", "cycle_a");
    guest.symlink("cycle_a", "cycle_b");
    guest.symlink("itself", "itself");
    for path in ["cycle_a", "itself"] {
        assert_eq!(guest.read_through(FOLLOW, path), Err(errno(Error::Loop)));
        assert_eq!(guest.read_through(NO_FOLLOW, path), Err(errno(Error::Loop)));
        assert_eq!(
            guest.open_lookup(FOLLOW, path, CREATE, READ | WRITE),
            Err(errno(Error::Loop))
        );
    }
    for lookup in [NO_FOLLOW, FOLLOW] {
        assert_eq!(
            guest.read_through(lookup, "cycle_a/inner"),
            Err(errno(Error::Loop))
        );
    }
    guest.symlink("data", "chain_0");
    for index in 1..48 {
        guest.symlink(&format!("chain_{}", index - 1), &format!("chain_{index}"));
    }
    assert_eq!(guest.read_through(FOLLOW, "chain_8"), Ok(b"hello".to_vec()));
    assert_eq!(
        guest.read_through(FOLLOW, "chain_47"),
        Err(errno(Error::Loop))
    );
}

impl Guest {
    /// `path_readlink` below the preopen into a `capacity` byte buffer; the
    /// bytes it reported as used, or the errno.
    fn readlink(&mut self, path: &str, capacity: usize) -> Result<Vec<u8>, i32> {
        const BUFFER: usize = 16_384;
        const USED: usize = 20_480;
        let [pointer, length] = self.text(0, path);
        self.put(BUFFER, &[0xAA; 64]);
        self.put(USED, &u32::MAX.to_le_bytes());
        match self.call(
            "path_readlink",
            &[
                i(ROOT),
                pointer,
                length,
                i(BUFFER as i32),
                i(capacity as i32),
                i(USED as i32),
            ],
        ) {
            0 => {
                let used = self.u32_at(USED) as usize;
                Ok(self.get(BUFFER, used))
            }
            error => {
                assert_eq!(self.u32_at(USED), u32::MAX, "{path}: no result on error");
                Err(error)
            }
        }
    }

    /// `path_symlink` below the preopen; the errno.
    fn try_symlink(&mut self, target: &str, link: &str) -> i32 {
        let [target_pointer, target_length] = self.text(0, target);
        let [link_pointer, link_length] = self.text(1, link);
        self.call(
            "path_symlink",
            &[
                target_pointer,
                target_length,
                i(ROOT),
                link_pointer,
                link_length,
            ],
        )
    }
}

#[task::test]
async fn path_readlink_reads_links_and_rejects_everything_else() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    guest.seed("data", b"hello").await;
    guest.symlink("data", "link");
    guest.symlink("cycle_b", "cycle_a");
    guest.symlink("cycle_a", "cycle_b");

    // The target, whole or truncated to the buffer, never NUL-terminated.
    assert_eq!(guest.readlink("link", 64), Ok(b"data".to_vec()));
    assert_eq!(guest.readlink("link", 2), Ok(b"da".to_vec()));
    // A cycle is read like any link: the final link is never followed.
    assert_eq!(guest.readlink("cycle_a", 64), Ok(b"cycle_b".to_vec()));

    // A file or a directory is not a link.
    assert_eq!(guest.readlink("data", 64), Err(errno(Error::Inval)));
    assert_eq!(guest.readlink("sub", 64), Err(errno(Error::Inval)));
    assert_eq!(guest.readlink("missing", 64), Err(errno(Error::Noent)));
    // A cycle earlier in the path ends in ELOOP.
    assert_eq!(guest.readlink("cycle_a/inner", 64), Err(errno(Error::Loop)));

    // A target that can leave the directory of the link is refused.
    for target in ["../data", "/sandbox/data", "sub/../data"] {
        assert_eq!(
            guest.try_symlink(target, "sub/leaves"),
            errno(Error::Notcapable)
        );
    }

    // An empty target names nothing, like POSIX `symlink("", link)`.
    assert_eq!(guest.try_symlink("", "empty"), errno(Error::Noent));
    assert_eq!(guest.readlink("empty", 64), Err(errno(Error::Noent)));
}

#[task::test]
async fn path_open_cannot_escape_through_a_final_or_chained_link() {
    // `absolute`, `parent` and `chain` lead to `/outside`.
    let mut guest = Guest::with_escape_routes().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "sub"), 0);
    for (target, link) in [
        ("/outside/secret", "/sandbox/escape_file"),
        ("../outside/secret", "/sandbox/escape_relative"),
        ("escape_file", "/sandbox/escape_chain"),
        ("../../outside", "/sandbox/sub/up"),
        ("sub/up", "/sandbox/escape_nested"),
        ("/outside/planted", "/sandbox/escape_dangling"),
    ] {
        guest
            .vfs
            .create_symlink(
                guest.task,
                xila::file_system::Path::new(target),
                xila::file_system::Path::new(link),
            )
            .await
            .unwrap();
    }
    let escape = errno(Error::Notcapable);

    // A final link that leads outside is ENOTCAPABLE when followed, for
    // reading, creating and truncating, and ELOOP when it is not.
    for link in [
        "escape_file",
        "escape_relative",
        "escape_chain",
        "escape_dangling",
    ] {
        for oflags in [0, CREATE, CREATE | TRUNCATE] {
            assert_eq!(
                guest.open_lookup(FOLLOW, link, oflags, READ | WRITE),
                Err(escape),
                "{link} {oflags}"
            );
            assert_eq!(
                guest.open_lookup(NO_FOLLOW, link, oflags, READ | WRITE),
                Err(errno(Error::Loop)),
                "{link} {oflags}"
            );
        }
    }
    for link in ["absolute", "parent", "chain", "escape_nested", "sub/up"] {
        assert_eq!(
            guest.open_directory_through(FOLLOW, link),
            Err(escape),
            "{link}"
        );
        assert_eq!(
            guest.open_directory_through(NO_FOLLOW, link),
            Err(errno(Error::Loop)),
            "{link}"
        );
    }
    // An escaping link earlier in the path is followed, and refused, either way.
    for lookup in [NO_FOLLOW, FOLLOW] {
        for path in [
            "absolute/secret",
            "parent/secret",
            "chain/secret",
            "escape_nested/secret",
            "sub/up/secret",
        ] {
            assert_eq!(
                guest.read_through(lookup, path),
                Err(escape),
                "{path} {lookup}"
            );
            assert_eq!(
                guest.open_lookup(lookup, path, CREATE | TRUNCATE, READ | WRITE),
                Err(escape),
                "{path} {lookup}"
            );
        }
        assert_eq!(
            guest.open_lookup(lookup, "chain/planted", CREATE, READ | WRITE),
            Err(escape)
        );
    }
    guest.assert_outside_untouched().await;
}

#[task::test]
async fn a_preopen_reached_through_a_link_is_resolved_once() {
    let mut guest = Guest::with_preopen(&[("/sandbox", "/alias")], "/alias").await;
    // The preopen names the directory the link led to when it was resolved.
    guest.seed("data", b"hello").await;
    assert_eq!(guest.read_through(NO_FOLLOW, "data"), Ok(b"hello".to_vec()));
    // Retargeting the link afterwards does not move the preopen.
    guest.vfs.remove(guest.task, "/alias").await.unwrap();
    guest
        .vfs
        .create_symlink(
            guest.task,
            xila::file_system::Path::new("/outside"),
            xila::file_system::Path::new("/alias"),
        )
        .await
        .unwrap();
    assert_eq!(
        guest.read_through(FOLLOW, "secret"),
        Err(errno(Error::Noent))
    );
    assert_eq!(guest.read_through(FOLLOW, "data"), Ok(b"hello".to_vec()));
    let fd = guest.create("fresh");
    assert_eq!(guest.call("fd_close", &[i(fd)]), 0);
    assert!(guest.exists("fresh").await);
    guest.assert_outside_untouched().await;

    // Only an existing directory can become a preopen.
    for path in ["/outside/secret", "/missing", "/sandbox/data"] {
        assert!(
            DirectoryVariant::preopen(guest.vfs, guest.task, path)
                .await
                .is_err(),
            "{path}"
        );
    }
    guest
        .vfs
        .create_symlink(
            guest.task,
            xila::file_system::Path::new("/missing"),
            xila::file_system::Path::new("/dangling"),
        )
        .await
        .unwrap();
    assert!(
        DirectoryVariant::preopen(guest.vfs, guest.task, "/dangling")
            .await
            .is_err()
    );
}

/// `path_open` below the preopen with explicit `oflags` and `fdflags`.
fn open_flags(
    guest: &mut Guest,
    path: &str,
    oflags: i32,
    rights: i64,
    fdflags: i32,
) -> Result<i32, i32> {
    let [pointer, length] = guest.text(0, path);
    let status = guest.call(
        "path_open",
        &[
            i(ROOT),
            i(FOLLOW),
            pointer,
            length,
            i(oflags),
            l(rights),
            l(0),
            i(fdflags),
            i(8000),
        ],
    );
    match status {
        0 => Ok(guest.u32_at(8000) as i32),
        error => Err(error),
    }
}

#[task::test]
async fn positioned_reads_use_the_vectors_validated_before_the_transfer() {
    // xila-project/applications#318: the first buffer overlaps the iovec table.
    // The bytes it receives rewrite the second entry to point at 2000, but the
    // call must keep the second vector it validated (1500, 4 bytes).
    let mut guest = Guest::new().await;
    let mut content = Vec::new();
    content.extend_from_slice(&1024u32.to_le_bytes());
    content.extend_from_slice(&16u32.to_le_bytes());
    content.extend_from_slice(&2000u32.to_le_bytes());
    content.extend_from_slice(&4u32.to_le_bytes());
    content.extend_from_slice(b"WXYZ");
    let fd = guest.file_with("vectors", &content);
    for (address, buffer, length) in [(1024, 1024u32, 16u32), (1032, 1500, 4)] {
        guest.put(address, &buffer.to_le_bytes());
        guest.put(address + 4, &length.to_le_bytes());
    }
    guest.put(1500, &[0; 4]);
    guest.put(2000, &[0; 4]);
    assert_eq!(
        guest.call("fd_pread", &[i(fd), i(1024), i(2), l(0), i(1100)]),
        0
    );
    assert_eq!(guest.u32_at(1100), 20);
    assert_eq!(guest.get(1500, 4), b"WXYZ");
    assert_eq!(guest.get(2000, 4), [0; 4]);
}

#[task::test]
async fn fd_seek_with_a_bad_result_address_leaves_the_cursor() {
    // xila-project/applications#323.
    let mut guest = Guest::new().await;
    let fd = guest.file_with("seek", b"0123456789");
    assert_eq!(
        guest.call("fd_seek", &[i(fd), l(5), i(0), i(65536 - 4)]),
        errno(Error::Fault)
    );
    assert_eq!(guest.tell(fd), Ok(0));
}

#[task::test]
async fn fd_seek_rights_imply_fd_tell_rights() {
    // xila-project/applications#327: `FD_SEEK` implies `FD_TELL` in Preview 1.
    let mut guest = Guest::new().await;
    guest.file_with("seek", b"0123456789");
    let fd = guest.open("seek", READ | SEEK).unwrap();
    assert_eq!(guest.call("fd_seek", &[i(fd), l(4), i(0), i(1100)]), 0);
    assert_eq!(guest.tell(fd), Ok(4));
    assert_eq!(guest.call("fd_seek", &[i(fd), l(0), i(1), i(1100)]), 0);
    assert_eq!(guest.u64_at(1100), 4);
    // Without either right, both position queries are refused.
    let fd = guest.open("seek", READ).unwrap();
    assert_eq!(guest.tell(fd), Err(errno(Error::Notcapable)));
}

#[task::test]
async fn path_open_decodes_every_flag_before_opening() {
    // xila-project/applications#324 and #341.
    let mut guest = Guest::new().await;
    let fd = guest.file_with("data", b"hello");
    assert_eq!(guest.call("fd_close", &[i(fd)]), 0);

    // TRUNCATE without CREATE truncates an existing file.
    let fd = open_flags(&mut guest, "data", TRUNCATE, READ | WRITE, 0).unwrap();
    assert_eq!(guest.call("fd_close", &[i(fd)]), 0);
    assert_eq!(guest.stat("data").await.unwrap().0, 0);
    // and still requires the file to exist.
    assert_eq!(
        open_flags(&mut guest, "missing", TRUNCATE, READ | WRITE, 0),
        Err(errno(Error::Noent))
    );

    // NONBLOCK is applied, not dropped.
    let fd = open_flags(&mut guest, "data", 0, READ, NONBLOCK).unwrap();
    assert_eq!(guest.fdstat(fd).unwrap().1, NONBLOCK as u16);

    // Undefined bits and contradictory requests change nothing.
    for (oflags, fdflags) in [
        (16, 0),
        (EXCLUSIVE, 0),
        (DIRECTORY | CREATE, 0),
        (DIRECTORY | TRUNCATE, 0),
        (DIRECTORY | EXCLUSIVE, 0),
        (CREATE, 32),
    ] {
        assert_eq!(
            open_flags(&mut guest, "new", oflags, READ | WRITE, fdflags),
            Err(errno(Error::Inval)),
            "{oflags} {fdflags}"
        );
    }
    assert!(!guest.exists("new").await);
    assert_eq!(
        open_flags(&mut guest, ".", DIRECTORY, 0, APPEND),
        Err(errno(Error::Notsup))
    );
    // wasi-libc `opendir` (`std::fs::read_dir`) opens directories with `NONBLOCK`.
    assert!(open_flags(&mut guest, ".", DIRECTORY, 0, NONBLOCK).is_ok());
}

#[task::test]
async fn fd_fdstat_set_rights_ignores_reserved_bits_of_the_request() {
    // xila-project/applications#341: a descriptor opened with `-1` holds the
    // defined rights, and repeating `-1` keeps them.
    let mut guest = Guest::new().await;
    let fd = guest.open_with("all", CREATE, -1).unwrap();
    let before = guest.fdstat(fd).unwrap();
    assert_eq!(before.2, u64::from(super::rights::DEFINED));
    assert_eq!(guest.call("fd_fdstat_set_rights", &[i(fd), l(-1), l(0)]), 0);
    assert_eq!(guest.fdstat(fd).unwrap(), before);
    // A defined right the descriptor lost cannot be requested back, also not
    // through `-1`.
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(fd), l(READ), l(0)]),
        0
    );
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(fd), l(-1), l(0)]),
        errno(Error::Notcapable)
    );
    assert_eq!(guest.fdstat(fd).unwrap().2, READ as u64);
    assert_eq!(
        guest.call("fd_fdstat_set_rights", &[i(fd), l(READ | WRITE), l(0)]),
        errno(Error::Notcapable)
    );
}

#[task::test]
async fn path_filestat_get_rejects_undefined_lookup_flags() {
    // xila-project/applications#325.
    let mut guest = Guest::new().await;
    guest.file_with("data", b"x");
    for flags in [2, 3, -1] {
        let [pointer, length] = guest.text(0, "data");
        assert_eq!(
            guest.call(
                "path_filestat_get",
                &[i(ROOT), i(flags), pointer, length, i(1300)]
            ),
            errno(Error::Inval),
            "{flags}"
        );
    }
}

#[task::test]
async fn fd_readdir_rejects_a_file_for_every_cookie() {
    // xila-project/applications#334.
    let mut guest = Guest::new().await;
    guest.file_with("data", b"x");
    let fd = guest.open("data", READ | right::FD_READDIR as i64).unwrap();
    for cookie in [0, 1, -1] {
        assert_eq!(
            guest.call("fd_readdir", &[i(fd), i(2000), i(512), l(cookie), i(1300)]),
            errno(Error::Notdir),
            "{cookie}"
        );
    }
}

#[task::test]
async fn fd_readdir_with_an_empty_buffer_does_not_read_the_directory() {
    // xila-project/applications#330: nothing fits, so no entry is read, even
    // for a cookie that a read would find past the end.
    let mut guest = Guest::new().await;
    assert_eq!(guest.with_path("path_create_directory", ROOT, "list"), 0);
    let directory = guest.open_directory("list", right::FD_READDIR);
    guest.put(1300, &[0xee; 4]);
    assert_eq!(
        guest.call(
            "fd_readdir",
            &[i(directory), i(2000), i(0), l(1000), i(1300)]
        ),
        0
    );
    assert_eq!(guest.u32_at(1300), 0);
}

#[task::test]
async fn path_open_checks_the_descriptor_number_before_opening() {
    // xila-project/applications#338: Preview 1 descriptors are below 2^31.
    let mut guest = Guest::new().await;
    let keep = guest.file_with("keep", b"data");
    assert_eq!(guest.call("fd_close", &[i(keep)]), 0);
    guest.backend.wasi().next_fd = 1 << 31;
    assert_eq!(
        guest.open_with("new", CREATE, READ | WRITE),
        Err(errno(Error::Mfile))
    );
    assert_eq!(
        guest.open_with("keep", TRUNCATE, READ | WRITE),
        Err(errno(Error::Mfile))
    );
    assert!(!guest.exists("new").await);
    assert_eq!(guest.contents("keep").await, b"data");
    // The last number a guest can receive is still given.
    guest.backend.wasi().next_fd = i32::MAX as u32;
    assert_eq!(guest.open_with("keep", 0, READ), Ok(i32::MAX));
    assert_eq!(guest.open_with("keep", 0, READ), Err(errno(Error::Mfile)));
}

#[task::test]
async fn removal_calls_check_the_entry_kind_in_the_removal() {
    // xila-project/applications#340: the kind is checked by the removal itself.
    let mut guest = Guest::new().await;
    assert_eq!(
        guest.with_path("path_create_directory", ROOT, "directory"),
        0
    );
    guest.file_with("file", b"x");
    assert_eq!(
        guest.with_path("path_unlink_file", ROOT, "directory"),
        errno(Error::Isdir)
    );
    assert_eq!(
        guest.with_path("path_remove_directory", ROOT, "file"),
        errno(Error::Notdir)
    );
    assert!(guest.exists("directory").await);
    assert!(guest.exists("file").await);
    assert_eq!(guest.with_path("path_unlink_file", ROOT, "file"), 0);
    assert_eq!(
        guest.with_path("path_remove_directory", ROOT, "directory"),
        0
    );
}

// The calls that wait suspend the guest. The engine completes the call, then
// resumes the guest with the errno as the result of the import.

#[task::test]
async fn a_waiting_path_call_resumes_the_guest_with_its_errno() {
    let mut guest = Guest::new().await;
    let [pointer, length] = guest.text(0, "missing");
    let status = guest.call("path_remove_directory", &[i(ROOT), pointer, length]);
    assert_eq!(status, errno(Error::Noent));
    assert_eq!(guest.backend.suspensions(), 1);
}

#[task::test]
async fn sched_yield_suspends_the_guest_and_returns_success() {
    let mut guest = Guest::new().await;
    assert_eq!(guest.call_waiting("sched_yield", &[]).await, 0);
    assert_eq!(guest.backend.suspensions(), 1);
}

#[task::test]
async fn poll_oneoff_sleeps_on_a_relative_clock_subscription() {
    const SUBSCRIPTION: usize = 2048;
    const EVENT: usize = 2112;
    const COUNT: usize = 2160;
    const TIMEOUT: u64 = 2_000_000;
    let mut guest = Guest::new().await;
    let mut subscription = [0u8; 48];
    subscription[..8].copy_from_slice(&7u64.to_le_bytes());
    // Tag 0: clock. Identifier 1: monotonic. Flags 0: relative timeout.
    subscription[16..20].copy_from_slice(&1u32.to_le_bytes());
    subscription[24..32].copy_from_slice(&TIMEOUT.to_le_bytes());
    guest.put(SUBSCRIPTION, &subscription);
    let start = std::time::Instant::now();
    let status = guest
        .call_waiting(
            "poll_oneoff",
            &[
                i(SUBSCRIPTION as i32),
                i(EVENT as i32),
                i(1),
                i(COUNT as i32),
            ],
        )
        .await;
    assert_eq!(status, 0);
    assert!(start.elapsed() >= core::time::Duration::from_nanos(TIMEOUT));
    assert_eq!(guest.u32_at(COUNT), 1);
    assert_eq!(guest.u64_at(EVENT), 7);
    // No error, event type clock.
    assert_eq!(guest.get(EVENT + 8, 3), [0, 0, 0]);
    assert!(guest.backend.suspensions() >= 1);
}

/// A guest whose standard input or output is one end of a pipe of 64 bytes.
async fn guest_with_pipe(
    descriptor: u32,
    state: xila::file_system::StateFlags,
) -> (Guest, File<'static>) {
    let mut guest = Guest::new().await;
    let (reader, writer) = File::create_unnamed_pipe(guest.vfs, 64, state).unwrap();
    let (item, other) = if descriptor == 0 {
        let file = reader.into_synchronous_file();
        (FileSystemItem::StandardInput(FileVariant { file }), writer)
    } else {
        let file = writer.into_synchronous_file();
        (FileSystemItem::StandardOutput(FileVariant { file }), reader)
    };
    guest.backend.wasi().files.insert(descriptor, item.into());
    // One vector of 16 bytes at 1200.
    guest.put(1100, &1200u32.to_le_bytes());
    guest.put(1104, &16u32.to_le_bytes());
    (guest, other)
}

const PIPE_TRANSFER: [Val; 3] = [Val::I32(1100), Val::I32(1), Val::I32(1108)];

#[task::test]
async fn a_nonblocking_read_of_an_empty_standard_input_is_try_again_without_suspension() {
    let (mut guest, _writer) = guest_with_pipe(0, xila::file_system::StateFlags::NonBlocking).await;
    let [vectors, count, moved] = PIPE_TRANSFER;
    assert_eq!(
        guest.call("fd_read", &[i(0), vectors, count, moved]),
        errno(Error::Again)
    );
    assert_eq!(guest.backend.suspensions(), 0);
}

#[task::test]
async fn a_blocking_read_of_standard_input_waits_for_the_bytes() {
    let (mut guest, mut writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    guest.backend.wasi().files.get_mut(&0).unwrap().rights.1 = 0;
    let [vectors, count, moved] = PIPE_TRANSFER;
    let arguments = [i(0), vectors, count, moved];
    let (status, written) =
        embassy_futures::join::join(guest.call_waiting("fd_read", &arguments), async {
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            writer.write(b"typed").await
        })
        .await;
    assert_eq!(written, Ok(5));
    assert_eq!(status, 0);
    assert_eq!(guest.u32_at(1108), 5);
    assert_eq!(guest.get(1200, 5), b"typed");
    assert_eq!(guest.backend.suspensions(), 1);

    // The descriptor keeps its number, its kind and its rights.
    let descriptor = guest.backend.wasi().files.get(&0).unwrap();
    assert!(matches!(descriptor.item, FileSystemItem::StandardInput(_)));
    assert_eq!(descriptor.rights.1, 0);

    // The end of the input ends the wait with a count of zero.
    let (status, ()) =
        embassy_futures::join::join(guest.call_waiting("fd_read", &arguments), async {
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            drop(writer);
        })
        .await;
    assert_eq!(status, 0);
    assert_eq!(guest.u32_at(1108), 0);
}

#[task::test]
async fn a_blocking_write_waits_for_space() {
    let (mut guest, mut reader) = guest_with_pipe(1, xila::file_system::StateFlags::empty()).await;
    guest.put(1200, &[b'a'; 16]);
    let [vectors, count, moved] = PIPE_TRANSFER;
    let arguments = [i(1), vectors, count, moved];
    for _ in 0..4 {
        assert_eq!(guest.call("fd_write", &arguments), 0);
    }
    assert_eq!(guest.backend.suspensions(), 0);

    guest.put(1200, &[b'b'; 16]);
    let mut received = [0; 64];
    let (status, read) =
        embassy_futures::join::join(guest.call_waiting("fd_write", &arguments), async {
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            reader.read(&mut received).await
        })
        .await;
    assert_eq!(read, Ok(64));
    assert_eq!(received, [b'a'; 64]);
    assert_eq!(status, 0);
    assert_eq!(guest.u32_at(1108), 16);
    assert_eq!(guest.backend.suspensions(), 1);
    assert_eq!(reader.read(&mut received).await, Ok(16));
    assert_eq!(received[..16], [b'b'; 16]);
}

#[task::test]
async fn a_stop_during_a_wait_ends_the_call_and_closes_the_file() {
    let (mut guest, mut writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    let control = guest.backend.control();
    let [vectors, count, moved] = PIPE_TRANSFER;
    let arguments = [i(0), vectors, count, moved];
    // The deadline makes the test fail when the host ignores the stop.
    let outcome =
        embassy_futures::select::select(guest.backend.run("fd_read", &arguments, false), async {
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            control.request_stop();
            xila::task::sleep(core::time::Duration::from_secs(5)).await;
        })
        .await;
    let embassy_futures::select::Either::First(result) = outcome else {
        panic!("the stop did not end the wait");
    };
    assert!(result.is_err());
    assert_eq!(guest.backend.suspensions(), 1);
    assert!(!guest.backend.wasi().files.contains_key(&0));
    // The pipe has no reader any more.
    assert_eq!(
        writer.write(b"late").await,
        Err(xila::io_error::Kind::BrokenPipe)
    );
}

#[task::test]
async fn a_transfer_that_waited_moves_at_most_256_bytes() {
    const LIMIT: usize = 256;
    let sent: Vec<u8> = (0..300).map(|index| index as u8).collect();
    let [vectors, count, moved] = PIPE_TRANSFER;
    for descriptor in [0, 1] {
        let mut guest = Guest::new().await;
        let blocking = xila::file_system::StateFlags::empty();
        let (mut reader, mut writer) = File::create_unnamed_pipe(guest.vfs, 512, blocking).unwrap();
        guest.put(1100, &1200u32.to_le_bytes());
        guest.put(1104, &300u32.to_le_bytes());
        guest.put(1200, &[0xee; 300]);
        let arguments = [i(descriptor), vectors, count, moved];
        let pause = || xila::task::sleep(core::time::Duration::from_millis(20));
        if descriptor == 0 {
            let file = reader.into_synchronous_file();
            let item = FileSystemItem::StandardInput(FileVariant { file });
            guest.backend.wasi().files.insert(0, item.into());
            let (status, written) =
                embassy_futures::join::join(guest.call_waiting("fd_read", &arguments), async {
                    pause().await;
                    writer.write(&sent).await
                })
                .await;
            assert_eq!((status, written), (0, Ok(300)));
            assert_eq!(guest.get(1200, LIMIT), sent[..LIMIT]);
            assert_eq!(guest.get(1200 + LIMIT, 44), [0xee; 44]);
        } else {
            assert_eq!(writer.write(&[0; 512]).await, Ok(512));
            let file = writer.into_synchronous_file();
            let item = FileSystemItem::StandardOutput(FileVariant { file });
            guest.backend.wasi().files.insert(1, item.into());
            guest.put(1200, &sent);
            let mut received = [0; 512];
            let (status, read) =
                embassy_futures::join::join(guest.call_waiting("fd_write", &arguments), async {
                    pause().await;
                    reader.read(&mut received).await
                })
                .await;
            assert_eq!((status, read), (0, Ok(512)));
            assert_eq!(reader.read(&mut received).await, Ok(LIMIT));
            assert_eq!(received[..LIMIT], sent[..LIMIT]);
        }
        assert_eq!(guest.u32_at(1108), LIMIT as u32);
        assert_eq!(guest.backend.suspensions(), 1);
    }
}

#[task::test]
async fn empty_vectors_do_not_wait_and_are_skipped() {
    let (mut guest, mut writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    // Two vectors: an empty one, then 16 bytes at 1200.
    guest.put(1092, &5000u32.to_le_bytes());
    guest.put(1096, &0u32.to_le_bytes());
    guest.put(1100, &1200u32.to_le_bytes());
    guest.put(1104, &16u32.to_le_bytes());
    for count in [0, 1] {
        guest.put(1108, &7u32.to_le_bytes());
        assert_eq!(
            guest.call("fd_read", &[i(0), i(1092), i(count), i(1108)]),
            0
        );
        assert_eq!(guest.u32_at(1108), 0);
    }
    assert_eq!(guest.backend.suspensions(), 0);

    let (status, written) = embassy_futures::join::join(
        guest.call_waiting("fd_read", &[i(0), i(1092), i(2), i(1108)]),
        async {
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            writer.write(b"typed").await
        },
    )
    .await;
    assert_eq!((status, written), (0, Ok(5)));
    assert_eq!(guest.get(1200, 5), b"typed");
    assert_eq!(guest.backend.suspensions(), 1);
}

/// A device whose control doubles its input, 20 milliseconds after the first
/// probe. `busy` devices answer `WouldBlock` and never wait.
struct SlowDevice {
    ready_at: std::sync::Mutex<Option<std::time::Instant>>,
    busy: bool,
}

// A command of the guest list with the read direction.
const DOUBLE: xila::file_system::ControlCommandIdentifier =
    <device::audio::GET_WRITABLE as xila::file_system::ControlCommand>::IDENTIFIER;

impl xila::file_system::MountOperations for SlowDevice {}
impl xila::file_system::DirectCharacterDevice for SlowDevice {}
impl xila::file_system::DirectBaseOperations for SlowDevice {
    fn read(
        &self,
        _: &mut core::task::Context<'_>,
        _: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        _: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }

    fn control(
        &self,
        context: &mut core::task::Context<'_>,
        command: xila::file_system::ControlCommandIdentifier,
        input: &xila::shared::AnyByLayout,
        output: &mut xila::shared::AnyByLayout,
    ) -> core::task::Poll<xila::io_error::Result<()>> {
        use core::task::Poll;
        if self.busy {
            return Poll::Ready(Err(xila::io_error::Kind::WouldBlock));
        }
        assert_eq!(command, DOUBLE);
        let now = std::time::Instant::now();
        let ready_at = *self
            .ready_at
            .lock()
            .unwrap()
            .get_or_insert(now + core::time::Duration::from_millis(20));
        if now < ready_at {
            context.waker().wake_by_ref();
            return Poll::Pending;
        }
        *output.cast_mutable::<u32>().unwrap() = input.cast::<u32>().unwrap() * 2;
        Poll::Ready(Ok(()))
    }
}

async fn guest_with_slow_device(busy: bool) -> Guest {
    let mut guest = Guest::new().await;
    let device = SlowDevice {
        ready_at: std::sync::Mutex::new(None),
        busy,
    };
    guest
        .vfs
        .mount_character_device(guest.task, "/slow", device)
        .await
        .unwrap();
    let flags = Flags::new(AccessFlags::Read, None, None);
    let file = SynchronousFile::open(guest.vfs, guest.task, "/slow", flags).unwrap();
    let item = FileSystemItem::File(FileVariant { file });
    guest.backend.wasi().files.insert(9, item.into());
    guest.put(1200, &21u32.to_le_bytes());
    guest.put(1216, &[0xee; 4]);
    guest
}

fn double_arguments() -> [Val; 6] {
    [i(9), i(DOUBLE.raw() as i32), i(1200), i(4), i(1216), i(4)]
}

#[task::test]
async fn a_blocking_control_waits_for_the_device() {
    let mut guest = guest_with_slow_device(false).await;
    assert_eq!(
        guest.call_waiting("fd_control", &double_arguments()).await,
        0
    );
    assert_eq!(guest.u32_at(1216), 42);
    assert_eq!(guest.backend.suspensions(), 1);
}

#[task::test]
async fn a_nonblocking_control_is_try_again_without_suspension() {
    let mut guest = guest_with_slow_device(false).await;
    assert_eq!(guest.call("fd_fdstat_set_flags", &[i(9), i(4)]), 0);
    assert_eq!(
        guest.call("fd_control", &double_arguments()),
        errno(Error::Again)
    );
    assert_eq!(guest.get(1216, 4), [0xee; 4]);
    assert_eq!(guest.backend.suspensions(), 0);
}

#[task::test]
async fn the_error_of_a_waiting_control_keeps_the_descriptor_open() {
    let mut guest = guest_with_slow_device(true).await;
    for _ in 0..2 {
        assert_eq!(
            guest.call_waiting("fd_control", &double_arguments()).await,
            errno(Error::Again)
        );
    }
    assert_eq!(guest.get(1216, 4), [0xee; 4]);
    assert_eq!(guest.call("fd_close", &[i(9)]), 0);
}

/// A `poll_oneoff` subscription. Tag 0 is a clock, 1 and 2 are `fd_read` and
/// `fd_write`. For a clock, `target` is the clock identifier, `timeout` the
/// deadline and `flags` 1 for an absolute deadline.
fn subscription(userdata: u64, tag: u8, target: u32, timeout: u64, flags: u16) -> [u8; 48] {
    let mut bytes = [0u8; 48];
    bytes[..8].copy_from_slice(&userdata.to_le_bytes());
    bytes[8] = tag;
    bytes[16..20].copy_from_slice(&target.to_le_bytes());
    bytes[24..32].copy_from_slice(&timeout.to_le_bytes());
    bytes[40..42].copy_from_slice(&flags.to_le_bytes());
    bytes
}

/// The addresses of the largest request: 64 subscriptions and 64 events.
const POLL_SUBSCRIPTIONS: usize = 0x8000;
const POLL_EVENTS: usize = 0x9000;
const POLL_COUNT: usize = 0xa000;
const MONOTONIC: u32 = 1;
const MILLISECOND: u64 = 1_000_000;

impl Guest {
    /// Writes `subscriptions`, then calls `poll_oneoff` in the executor.
    async fn poll(&mut self, subscriptions: &[[u8; 48]]) -> i32 {
        for (index, subscription) in subscriptions.iter().enumerate() {
            self.put(POLL_SUBSCRIPTIONS + index * 48, subscription);
        }
        self.put(POLL_COUNT, &[0xee; 4]);
        self.call_waiting(
            "poll_oneoff",
            &[
                i(POLL_SUBSCRIPTIONS as i32),
                i(POLL_EVENTS as i32),
                i(subscriptions.len() as i32),
                i(POLL_COUNT as i32),
            ],
        )
        .await
    }

    /// The user data of event `index`.
    fn event(&mut self, index: usize) -> u64 {
        self.u64_at(POLL_EVENTS + index * 32)
    }
}

#[task::test]
async fn poll_oneoff_reports_only_the_subscriptions_that_are_due() {
    let mut guest = Guest::new().await;
    let status = guest
        .poll(&[
            subscription(1, 0, MONOTONIC, 60_000 * MILLISECOND, 0),
            subscription(2, 0, MONOTONIC, MILLISECOND, 0),
        ])
        .await;
    assert_eq!(status, 0);
    assert_eq!(guest.u32_at(POLL_COUNT), 1);
    assert_eq!(guest.event(0), 2);
    assert_eq!(guest.backend.suspensions(), 1);
}

#[task::test]
async fn poll_oneoff_waits_for_an_absolute_deadline() {
    let mut guest = Guest::new().await;
    assert_eq!(
        guest.call("clock_time_get", &[i(MONOTONIC as i32), l(0), i(1300)]),
        0
    );
    let deadline = guest.u64_at(1300) + 2 * MILLISECOND;
    let status = guest
        .poll(&[subscription(5, 0, MONOTONIC, deadline, 1)])
        .await;
    assert_eq!(status, 0);
    assert_eq!(guest.u32_at(POLL_COUNT), 1);
    assert_eq!(guest.event(0), 5);
    assert_eq!(
        guest.call("clock_time_get", &[i(MONOTONIC as i32), l(0), i(1300)]),
        0
    );
    assert!(guest.u64_at(1300) >= deadline);
}

#[task::test]
async fn poll_oneoff_with_a_zero_timeout_completes_after_one_suspension() {
    let mut guest = Guest::new().await;
    let status = guest.poll(&[subscription(9, 0, MONOTONIC, 0, 0)]).await;
    assert_eq!(status, 0);
    assert_eq!(guest.u32_at(POLL_COUNT), 1);
    assert_eq!(guest.event(0), 9);
    assert_eq!(guest.backend.suspensions(), 1);
}

const TAG_CLOCK: u8 = 0;
const TAG_READ: u8 = 1;
const TAG_WRITE: u8 = 2;
const FLAG_HANGUP: u16 = 1;
/// A deadline that no test reaches.
const MINUTE: u64 = 60_000 * MILLISECOND;

/// The fields of one event.
#[derive(Debug, PartialEq)]
struct Event {
    userdata: u64,
    error: i32,
    tag: u8,
    bytes: u64,
    flags: u16,
}

impl Event {
    fn ready(userdata: u64, tag: u8, bytes: u64) -> Self {
        let (error, flags) = (0, 0);
        Self {
            userdata,
            error,
            tag,
            bytes,
            flags,
        }
    }

    fn failed(userdata: u64, tag: u8, error: Error) -> Self {
        let error = errno(error);
        Self {
            error,
            ..Self::ready(userdata, tag, 0)
        }
    }
}

impl Guest {
    /// The events that the last poll wrote.
    fn events(&mut self) -> Vec<Event> {
        let count = self.u32_at(POLL_COUNT) as usize;
        (0..count)
            .map(|index| {
                let start = POLL_EVENTS + index * 32;
                let record = self.get(start, 32);
                Event {
                    userdata: self.u64_at(start),
                    error: i32::from(u16::from_le_bytes([record[8], record[9]])),
                    tag: record[10],
                    bytes: self.u64_at(start + 16),
                    flags: u16::from_le_bytes([record[24], record[25]]),
                }
            })
            .collect()
    }

    /// Polls while `other` runs. `other` starts after the guest waits.
    async fn poll_with<T>(
        &mut self,
        subscriptions: &[[u8; 48]],
        other: impl Future<Output = T>,
    ) -> T {
        let (status, output) = embassy_futures::join::join(self.poll(subscriptions), async {
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            other.await
        })
        .await;
        assert_eq!(status, 0);
        output
    }
}

#[task::test]
async fn poll_oneoff_waits_for_the_bytes_of_a_pipe() {
    let (mut guest, mut writer) =
        guest_with_pipe(0, xila::file_system::StateFlags::NonBlocking).await;
    // No clock: only the pipe can end the wait.
    let readable = [subscription(7, TAG_READ, 0, 0, 0)];
    let written = guest.poll_with(&readable, writer.write(b"typed")).await;
    assert_eq!(written, Ok(5));
    assert_eq!(guest.events(), [Event::ready(7, TAG_READ, 5)]);
    assert_eq!(guest.backend.suspensions(), 1);

    // The poll consumed nothing, and a second one does not wait.
    assert_eq!(guest.poll(&readable).await, 0);
    assert_eq!(guest.events(), [Event::ready(7, TAG_READ, 5)]);
    let [vectors, count, moved] = PIPE_TRANSFER;
    assert_eq!(guest.call("fd_read", &[i(0), vectors, count, moved]), 0);
    assert_eq!(guest.get(1200, 5), b"typed");

    // The end of the input also ends the wait.
    guest.poll_with(&readable, async { drop(writer) }).await;
    let ended = Event {
        flags: FLAG_HANGUP,
        ..Event::ready(7, TAG_READ, 0)
    };
    assert_eq!(guest.events(), [ended]);
}

#[task::test]
async fn poll_oneoff_reports_each_subscription_for_the_same_descriptor() {
    let (mut guest, mut writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    let twice = [1, 2].map(|userdata| subscription(userdata, TAG_READ, 0, 0, 0));
    guest
        .poll_with(&twice, writer.write(b"typed"))
        .await
        .unwrap();
    let events = [1, 2].map(|userdata| Event::ready(userdata, TAG_READ, 5));
    assert_eq!(guest.events(), events);
}

#[task::test]
async fn poll_oneoff_waits_for_64_descriptor_subscriptions() {
    let (mut guest, mut writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    let largest: Vec<_> = (0..64)
        .map(|userdata| subscription(userdata, TAG_READ, 0, 0, 0))
        .collect();
    guest
        .poll_with(&largest, writer.write(b"typed"))
        .await
        .unwrap();
    let events: Vec<_> = (0..64)
        .map(|userdata| Event::ready(userdata, TAG_READ, 5))
        .collect();
    assert_eq!(guest.events(), events);
    assert_eq!(guest.backend.suspensions(), 1);
}

#[task::test]
async fn poll_oneoff_waits_for_space_in_a_pipe() {
    let (mut guest, mut reader) =
        guest_with_pipe(1, xila::file_system::StateFlags::NonBlocking).await;
    let [vectors, count, moved] = PIPE_TRANSFER;
    let writable = [subscription(8, TAG_WRITE, 1, 0, 0)];
    assert_eq!(guest.poll(&writable).await, 0);
    assert_eq!(guest.events(), [Event::ready(8, TAG_WRITE, 0)]);
    for _ in 0..4 {
        assert_eq!(guest.call("fd_write", &[i(1), vectors, count, moved]), 0);
    }
    let mut received = [0; 64];
    let read = guest.poll_with(&writable, reader.read(&mut received)).await;
    assert_eq!(read, Ok(64));
    assert_eq!(guest.events(), [Event::ready(8, TAG_WRITE, 0)]);

    for _ in 0..4 {
        assert_eq!(guest.call("fd_write", &[i(1), vectors, count, moved]), 0);
    }
    guest.poll_with(&writable, async { drop(reader) }).await;
    assert_eq!(guest.events(), [Event::failed(8, TAG_WRITE, Error::Pipe)]);
}

#[task::test]
async fn poll_oneoff_ends_at_the_first_of_a_clock_and_a_descriptor() {
    let (mut guest, mut writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    let readable = subscription(1, TAG_READ, 0, 0, 0);
    // Zero is the timeout of a guest that only asks for the present state.
    for timeout in [0, 2 * MILLISECOND] {
        let clock = subscription(2, TAG_CLOCK, MONOTONIC, timeout, 0);
        assert_eq!(guest.poll(&[readable, clock]).await, 0);
        assert_eq!(guest.events(), [Event::ready(2, TAG_CLOCK, 0)]);
    }
    let clock = subscription(2, TAG_CLOCK, MONOTONIC, MINUTE, 0);
    let start = std::time::Instant::now();
    let written = guest
        .poll_with(&[clock, readable], writer.write(b"key"))
        .await;
    assert_eq!(written, Ok(3));
    assert_eq!(guest.events(), [Event::ready(1, TAG_READ, 3)]);
    assert!(start.elapsed() < core::time::Duration::from_secs(30));

    // Both are due.
    let clock = subscription(2, TAG_CLOCK, MONOTONIC, 0, 0);
    assert_eq!(guest.poll(&[clock, readable]).await, 0);
    let both = [Event::ready(2, TAG_CLOCK, 0), Event::ready(1, TAG_READ, 3)];
    assert_eq!(guest.events(), both);
}

#[task::test]
async fn poll_oneoff_reports_a_descriptor_that_cannot_become_ready_as_an_event() {
    let (mut guest, _writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    let limited = guest.create("limited");
    let rights = TEST_FILE_RIGHTS & !i64::from(right::POLL_FD_READWRITE);
    let arguments = [i(limited), l(rights), l(0)];
    assert_eq!(guest.call("fd_fdstat_set_rights", &arguments), 0);
    let closed = guest.create("closed");
    assert_eq!(guest.call("fd_close", &[i(closed)]), 0);
    for (descriptor, tag, error) in [
        (closed, TAG_READ, Error::Badf),
        (closed, TAG_WRITE, Error::Badf),
        (-1, TAG_READ, Error::Badf),
        // The access mode of the read end of the pipe.
        (0, TAG_WRITE, Error::Badf),
        (limited, TAG_READ, Error::Notcapable),
        (ROOT, TAG_READ, Error::Isdir),
    ] {
        // Without the error event, the clock would end the wait.
        let status = guest
            .poll(&[
                subscription(1, TAG_CLOCK, MONOTONIC, MINUTE, 0),
                subscription(2, tag, descriptor as u32, 0, 0),
            ])
            .await;
        assert_eq!(status, 0);
        assert_eq!(guest.events(), [Event::failed(2, tag, error)]);
    }
}

#[task::test]
async fn poll_oneoff_checks_the_request_before_the_wait() {
    let (mut guest, _writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    guest.put(POLL_SUBSCRIPTIONS, &subscription(1, TAG_READ, 0, 0, 0));
    guest.put(POLL_COUNT, &[0xee; 4]);
    let [input, events, written] =
        [POLL_SUBSCRIPTIONS, POLL_EVENTS, POLL_COUNT].map(|a| i(a as i32));
    let outside = i(0x1_0000 - 4);
    for (arguments, error) in [
        ([outside, events, i(1), written], Error::Fault),
        ([input, outside, i(1), written], Error::Fault),
        ([input, events, i(1), i(0x1_0000)], Error::Fault),
        ([input, events, i(0), written], Error::Inval),
        ([input, events, i(65), written], Error::Inval),
    ] {
        assert_eq!(guest.call("poll_oneoff", &arguments), errno(error));
    }
    assert_eq!(guest.u32_at(POLL_COUNT), 0xeeee_eeee);
    assert_eq!(guest.backend.suspensions(), 0);
}

#[task::test]
async fn a_stop_ends_a_poll_that_waits_for_a_descriptor() {
    let (mut guest, _writer) = guest_with_pipe(0, xila::file_system::StateFlags::empty()).await;
    let control = guest.backend.control();
    guest.put(POLL_SUBSCRIPTIONS, &subscription(1, TAG_READ, 0, 0, 0));
    let arguments = [POLL_SUBSCRIPTIONS, POLL_EVENTS, 1, POLL_COUNT].map(|value| i(value as i32));
    // The deadline makes the test fail when the host ignores the stop.
    let outcome = embassy_futures::select::select(
        guest.backend.run("poll_oneoff", &arguments, false),
        async {
            xila::task::sleep(core::time::Duration::from_millis(20)).await;
            control.request_stop();
            xila::task::sleep(core::time::Duration::from_secs(5)).await;
        },
    )
    .await;
    let embassy_futures::select::Either::First(result) = outcome else {
        panic!("the stop did not end the wait");
    };
    assert!(result.is_err());
    assert_eq!(guest.backend.suspensions(), 1);

    // The timer of the ended wait can still wake this task for 100 milliseconds.
    xila::task::sleep(core::time::Duration::from_millis(150)).await;
    // Without a waiter that stays, the notification does not wake this task.
    let start = std::time::Instant::now();
    xila::file_system::readiness::notify_readiness();
    let nanoseconds = 50 * MILLISECOND;
    xila::task::wait_for_wake(Some(xila::task::deadline_after_nanoseconds(nanoseconds))).await;
    assert!(start.elapsed() >= core::time::Duration::from_nanos(nanoseconds));
}

/// A device with the readiness of the test, or without a readiness probe.
struct ProbeDevice(&'static std::sync::Mutex<Option<ReadyEvents>>);

impl xila::file_system::MountOperations for ProbeDevice {}
impl xila::file_system::DirectBaseOperations for ProbeDevice {
    fn read(
        &self,
        _: &mut core::task::Context<'_>,
        _: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::WouldBlock))
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        _: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::WouldBlock))
    }
}
impl xila::file_system::DirectCharacterDevice for ProbeDevice {
    fn readiness(&self, interests: ReadyEvents) -> xila::io_error::Result<Option<ReadyEvents>> {
        let events = *self.0.lock().unwrap();
        Ok(events.map(|events| events & (interests | ReadyEvents::ERROR)))
    }
}

#[task::test]
async fn poll_oneoff_waits_for_the_notification_of_a_device() {
    let mut guest = Guest::new().await;
    let state: &'static std::sync::Mutex<_> =
        Box::leak(Box::new(std::sync::Mutex::new(Some(ReadyEvents::WRITE))));
    guest
        .vfs
        .mount_character_device(guest.task, "/probe", ProbeDevice(state))
        .await
        .unwrap();
    let flags = Flags::new(AccessFlags::READ_WRITE, None, None);
    let file = SynchronousFile::open(guest.vfs, guest.task, "/probe", flags).unwrap();
    let item = FileSystemItem::File(FileVariant { file });
    guest.backend.wasi().files.insert(9, item.into());
    let readable = [subscription(3, TAG_READ, 9, 0, 0)];
    // The device can be written, but the guest waits for a read.
    guest
        .poll_with(&readable, async {
            *state.lock().unwrap() = Some(ReadyEvents::READ);
            assert_ne!(xila::file_system::readiness::notify_readiness(), 0);
        })
        .await;
    assert_eq!(guest.events(), [Event::ready(3, TAG_READ, 0)]);

    *state.lock().unwrap() = Some(ReadyEvents::ERROR);
    assert_eq!(guest.poll(&readable).await, 0);
    assert_eq!(guest.events(), [Event::failed(3, TAG_READ, Error::Io)]);

    // A device without a probe is always ready.
    *state.lock().unwrap() = None;
    assert_eq!(guest.poll(&readable).await, 0);
    assert_eq!(guest.events(), [Event::ready(3, TAG_READ, 0)]);
}

/// What [`RandomDevice`] gave, and the largest number of bytes of one read.
#[derive(Clone, Copy)]
struct RandomState {
    given: usize,
    reads: usize,
    maximum: usize,
}

/// A random source whose byte `i` is `i % 251`, a period that no part of a
/// request has.
struct RandomDevice(&'static std::sync::Mutex<RandomState>);

impl xila::file_system::MountOperations for RandomDevice {}
impl xila::file_system::DirectCharacterDevice for RandomDevice {}

impl xila::file_system::DirectBaseOperations for RandomDevice {
    fn read(
        &self,
        _: &mut core::task::Context<'_>,
        buffer: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| {
            let mut state = self.0.lock().unwrap();
            state.reads += 1;
            let count = buffer.len().min(state.maximum);
            for (index, byte) in buffer[..count].iter_mut().enumerate() {
                *byte = ((state.given + index) % 251) as u8;
            }
            state.given += count;
            Ok(count)
        })
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        buffer: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| Ok(buffer.len()))
    }
}

#[task::test]
async fn clocks_return_efault_for_an_output_outside_memory() {
    let mut guest = Guest::new().await;
    // The last four bytes of the page cannot hold a 64-bit result.
    for output in [0x1_0000 - 4, 0x1_0000, -8] {
        assert_eq!(
            guest.call("clock_time_get", &[i(0), l(1), i(output)]),
            errno(Error::Fault)
        );
        assert_eq!(
            guest.call("clock_res_get", &[i(0), i(output)]),
            errno(Error::Fault)
        );
    }
    assert_eq!(guest.get(0x1_0000 - 4, 4), [0; 4]);
}

/// Start of the buffer of `random_get`: after the arguments and the result of
/// the WAMR backend.
const RANDOM_BUFFER: usize = 61_000;
const LARGE_REQUEST: usize = 100_000;

/// A guest with memory for [`LARGE_REQUEST`] and a random device that gives
/// `maximum` bytes at most for each read.
async fn guest_with_random_device(
    maximum: usize,
) -> (Guest, &'static std::sync::Mutex<RandomState>) {
    let guest = Guest::with_memory(&[], "/sandbox", 3).await;
    for path in ["/devices", "/devices/random"] {
        guest.vfs.create_directory(guest.task, &path).await.unwrap();
    }
    let state = &*Box::leak(Box::new(std::sync::Mutex::new(RandomState {
        given: 0,
        reads: 0,
        maximum,
    })));
    let path = xila::file_system::Path::from_str("/devices/random/source");
    guest
        .vfs
        .mount_character_device(guest.task, path, RandomDevice(state))
        .await
        .unwrap();
    (guest, state)
}

fn random_request(length: usize) -> [Val; 2] {
    [i(RANDOM_BUFFER as i32), i(length as i32)]
}

#[task::test]
async fn random_get_fills_the_guest_buffer_also_with_short_reads() {
    use super::limits::RANDOM_CHUNK_BYTES;

    for maximum in [32, usize::MAX] {
        let (mut guest, state) = guest_with_random_device(maximum).await;
        let (part, next) = (RANDOM_CHUNK_BYTES, RANDOM_CHUNK_BYTES + 1);
        for length in [0, 1, 32, 33, part, next, 1000, LARGE_REQUEST] {
            *state.lock().unwrap() = RandomState {
                given: 0,
                reads: 0,
                maximum,
            };
            guest.put(RANDOM_BUFFER, &std::vec![0xee; LARGE_REQUEST + 1]);
            let status = guest
                .call_waiting("random_get", &random_request(length))
                .await;
            assert_eq!(status, 0, "{length} bytes, {maximum} for each read");
            let reads = state.lock().unwrap().reads;
            assert_eq!(reads, length.div_ceil(maximum.min(RANDOM_CHUNK_BYTES)));
            let mut expected: Vec<u8> = (0..length).map(|index| (index % 251) as u8).collect();
            // The byte after the buffer does not change.
            expected.push(0xee);
            assert!(
                guest.get(RANDOM_BUFFER, length + 1) == expected,
                "{length} bytes, {maximum} for each read"
            );
        }
    }
}

#[task::test]
async fn random_get_fails_without_random_bytes_or_with_an_invalid_buffer() {
    // No device: the call fails after its suspension.
    let mut guest = Guest::new().await;
    let status = guest.call_waiting("random_get", &random_request(16)).await;
    assert_eq!(status, errno(Error::Io));

    // A device that gives nothing.
    let (mut guest, state) = guest_with_random_device(0).await;
    let status = guest.call_waiting("random_get", &random_request(16)).await;
    assert_eq!(status, errno(Error::Io));
    assert_eq!(state.lock().unwrap().reads, 1);

    // An invalid buffer fails before the suspension.
    let suspensions = guest.backend.suspensions();
    let status = guest.call("random_get", &[i(-16), i(32)]);
    assert_eq!(status, errno(Error::Fault));
    assert_eq!(guest.backend.suspensions(), suspensions);
}

#[task::test]
async fn a_large_random_get_gives_turns_to_another_task() {
    let (mut guest, state) = guest_with_random_device(32).await;
    let (observer, _) = task::test_manager()
        .spawn(guest.task, "Observer", None, move |_| async move {
            // The reads between two turns of this task.
            let (mut previous, mut largest) = (0, 0);
            while previous < LARGE_REQUEST.div_ceil(32) {
                let reads = state.lock().unwrap().reads;
                largest = largest.max(reads - previous);
                previous = reads;
                task::yield_now().await;
            }
            largest
        })
        .await
        .unwrap();
    let request = random_request(LARGE_REQUEST);
    assert_eq!(guest.call_waiting("random_get", &request).await, 0);
    // One part has 256 bytes.
    assert!(observer.join().await <= 2 * 256 / 32);
}

#[task::test]
async fn a_stop_ends_a_large_random_get() {
    let (mut guest, state) = guest_with_random_device(32).await;
    let control = guest.backend.control();
    let request = random_request(LARGE_REQUEST);
    let call = guest.backend.run("random_get", &request, false);
    let (result, ()) = embassy_futures::join::join(call, async {
        while state.lock().unwrap().reads == 0 {
            task::yield_now().await;
        }
        control.request_stop();
    })
    .await;
    assert!(result.is_err());
    assert!(state.lock().unwrap().reads <= 2 * 256 / 32);
}

#[task::test]
async fn paths_that_are_not_utf8_are_rejected_before_the_call_waits() {
    let mut guest = Guest::new().await;
    let [pointer, length] = guest.text(0, "valid");
    guest.put(5000, b"a\xff");
    let invalid = [i(5000), i(2)];
    let expected = errno(Error::Ilseq);
    for name in [
        "path_remove_directory",
        "path_unlink_file",
        "path_create_directory",
    ] {
        assert_eq!(
            guest.call(name, &[i(ROOT), invalid[0], invalid[1]]),
            expected,
            "{name}"
        );
    }
    // Both paths of a two-path call are checked.
    for [target, link] in [[invalid, [pointer, length]], [[pointer, length], invalid]] {
        assert_eq!(
            guest.call(
                "path_symlink",
                &[target[0], target[1], i(ROOT), link[0], link[1]]
            ),
            expected
        );
        assert_eq!(
            guest.call(
                "path_rename",
                &[i(ROOT), target[0], target[1], i(ROOT), link[0], link[1]]
            ),
            expected
        );
    }
    assert_eq!(guest.backend.suspensions(), 0);
}

#[task::test]
async fn a_relative_realtime_timeout_needs_no_valid_realtime_clock() {
    const REALTIME: u32 = 0;
    let mut guest = Guest::new().await;
    guest.clock.invalidate();
    let status = guest
        .poll(&[subscription(3, 0, REALTIME, MILLISECOND, 0)])
        .await;
    assert_eq!(status, 0);
    assert_eq!(guest.event(0), 3);
    // An absolute deadline on that clock still needs it.
    let status = guest
        .poll(&[subscription(3, 0, REALTIME, MILLISECOND, 1)])
        .await;
    assert_eq!(status, errno(Error::Io));
}

// A desktop host wakes each poll after 100 milliseconds to check for a shutdown,
// so this test also passes without the one-second limit. `poll_tests.rs` tests
// the limit.
#[task::test]
async fn an_absolute_realtime_deadline_completes_after_a_step_of_the_clock() {
    const REALTIME: u32 = 0;
    let mut guest = Guest::new().await;
    let set = |clock: &xila::time::Manager<'_>, seconds| {
        clock
            .set_realtime(xila::time::RealtimeSample {
                timestamp: xila::time::Timestamp::new(seconds, 0).unwrap(),
                source: xila::time::ClockSource::Manual,
                resolution: core::time::Duration::from_secs(1),
                accuracy: None,
            })
            .unwrap();
    };
    let clock = guest.clock;
    set(clock, 1_000);
    // One hour ahead. The step makes the deadline due.
    let deadline = subscription(4, 0, REALTIME, 4_600 * 1_000 * MILLISECOND, 1);
    let subscriptions = [deadline];
    let mut poll = core::pin::pin!(guest.poll(&subscriptions));
    let start = std::time::Instant::now();
    let mut stepped = false;
    let status = core::future::poll_fn(|context| {
        let result = poll.as_mut().poll(context);
        if result.is_pending() && !stepped {
            stepped = true;
            set(clock, 5_000);
        }
        result
    })
    .await;
    assert_eq!(status, 0);
    assert!(start.elapsed() < core::time::Duration::from_secs(30));
}
