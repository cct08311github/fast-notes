use std::path::{Path, PathBuf};
use std::{fs, io};

use crate::folder::{RealShare, Share};

/// Without a name to take the place of, as links do it.
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

fn empty(name: &str) -> PathBuf {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/share-test");
    let folder = target.join(name);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn a_real_folder_does_what_it_says() {
    let root = empty("real");
    let mut share = RealShare::new(root.clone(), move_new);
    let [a, b] = ["x/y/a", "x/y/b"].map(Path::new);
    assert_eq!(share.read(a, 9).unwrap(), None);
    assert_eq!(share.names(Path::new("x/y")).unwrap(), [""; 0]);
    share.write(a, b"12345").unwrap();
    assert_eq!(share.read(a, 9).unwrap().unwrap(), b"12345");
    assert_eq!(share.read(a, 3).unwrap().unwrap(), b"1234");
    assert!(share.write(a, b"6").is_err());
    share.write(b, b"6").unwrap();
    let error = share.rename(b, a).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    share.rename(b, Path::new("x/y/c")).unwrap();
    assert_eq!(share.names(Path::new("x/y")).unwrap(), ["a", "c"]);
    share.remove(a).unwrap();
    assert_eq!(share.names(Path::new("x/y")).unwrap(), ["c"]);

    // One that cannot be reached is not an empty one.
    fs::remove_dir_all(root).unwrap();
    assert!(share.read(a, 9).is_err());
    assert!(share.names(Path::new("x")).is_err());
    assert!(share.write(a, b"1").is_err());
}

#[cfg(unix)]
#[test]
fn links_lead_nowhere() {
    let root = empty("links");
    let outside = empty("outside");
    fs::write(outside.join("a"), "secret").unwrap();
    fs::create_dir(root.join("x")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("x/dir")).unwrap();
    std::os::unix::fs::symlink(outside.join("a"), root.join("x/file")).unwrap();
    let mut share = RealShare::new(root, move_new);
    assert!(share.read(Path::new("x/file"), 9).is_err());
    assert!(share.read(Path::new("x/dir/a"), 9).is_err());
    assert!(share.names(Path::new("x/dir")).is_err());
    assert!(share.write(Path::new("x/dir/b"), b"1").is_err());
    assert_eq!(fs::read_dir(outside).unwrap().count(), 1);
}
