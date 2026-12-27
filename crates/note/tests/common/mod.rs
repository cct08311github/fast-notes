//! A disk in memory that outlives the vault on it.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use fastnotes_vault::disk::{Disk, MemDisk};

#[allow(dead_code)]
pub mod space;

/// A disk two owners can look at.
#[derive(Clone)]
pub struct Shared(pub Rc<RefCell<MemDisk>>);

impl Shared {
    pub fn new(disk: MemDisk) -> Self {
        Shared(Rc::new(RefCell::new(disk)))
    }
}

macro_rules! forward {
    ($($name:ident($($arg:ident: $t:ty),*) -> $r:ty;)*) => {
        impl Disk for Shared {
            type File = <MemDisk as Disk>::File;
            type Lock = ();
            $(fn $name(&mut self, $($arg: $t),*) -> fastnotes_vault::Result<$r> {
                self.0.borrow_mut().$name($($arg),*)
            })*
        }
    };
}

forward! {
    lock(path: &Path) -> ();
    create_new(path: &Path) -> Self::File;
    open(path: &Path) -> Self::File;
    read_at(file: &Self::File, offset: u64, out: &mut [u8]) -> usize;
    write_at(file: &Self::File, offset: u64, data: &[u8]) -> ();
    len(file: &Self::File) -> u64;
    sync_file(file: &Self::File) -> ();
    sync_dir(dir: &Path) -> ();
    rename(from: &Path, to: &Path) -> ();
    remove(path: &Path) -> ();
    create_dir(dir: &Path) -> ();
    list(dir: &Path) -> Vec<std::path::PathBuf>;
}
