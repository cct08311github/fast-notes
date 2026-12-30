//! Passwords, parameters, the recovery key, the header and its copies.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;

use common::{array, hex, load};
use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::CountingRng;
use fastnotes_vault::header::*;
use fastnotes_vault::keys::*;
use fastnotes_vault::quick::Quick;
use fastnotes_vault::recovery::RecoveryKey;
use fastnotes_vault::ErrorKind;

const VECTORS: &str = include_str!("vectors/format_v1.txt");
const RAM: u64 = 8 << 30;
const PARAMS: Argon2Params = Argon2Params::MINIMUM;
const PASSWORD: &str = "invented password 01";
const OTHER: &str = "another invented one 02";

fn paths() -> HeaderPaths {
    HeaderPaths {
        first: "vault/vault.hdr".into(),
        second: "vault/vault.hdr2".into(),
        outside: "anchors/id".into(),
    }
}

fn created() -> (MemDisk, Unlocked, RecoveryKey) {
    let (unlocked, recovery) = new_personal(PASSWORD, PARAMS, RAM, &mut CountingRng(9)).unwrap();
    let mut disk = MemDisk::default();
    write_new(&mut disk, &paths(), &unlocked).unwrap();
    (disk, unlocked, recovery)
}

fn set_all(disk: &mut MemDisk, bytes: &[u8]) {
    let p = paths();
    for path in [p.first, p.second, p.outside] {
        disk.put(&path, bytes.to_vec());
    }
}

fn open(disk: &mut MemDisk, password: &str) -> Result<Unlocked, ErrorKind> {
    open_with_password(disk, &paths(), password, RAM).map_err(|e| e.kind)
}

#[test]
fn a_secret_is_checked_against_a_header_in_memory() {
    let (_, unlocked, recovery) = created();
    let header = &unlocked.header;
    assert_eq!(check_password(header, PASSWORD, RAM), Ok(()));
    assert_eq!(check_recovery(header, &recovery), Ok(()));
    let wrong = Err(ErrorKind::WrongSecretOrDamaged.into());
    assert_eq!(check_password(header, OTHER, RAM), wrong);
    let (_, other) = new_personal(OTHER, PARAMS, RAM, &mut CountingRng(5)).unwrap();
    assert_eq!(check_recovery(header, &other), wrong);
}

#[test]
fn rescue_headers_keep_their_version_and_recovery_slot_on_password_change() {
    let mut rng = CountingRng(7);
    let (mut own, recovery) = new_rescue(PASSWORD, PARAMS, RAM, &mut rng).unwrap();
    let mut disk = MemDisk::default();
    write_new(&mut disk, &paths(), &own).unwrap();
    let previous = own.header.clone();
    for pass in [PASSWORD, OTHER] {
        if pass == OTHER {
            change_password(&mut disk, &paths(), &mut own, OTHER, PARAMS, RAM, &mut rng).unwrap();
            assert!(open(&mut disk, PASSWORD).is_err());
        }
        let header = open(&mut disk, pass).unwrap().header;
        assert!(header.rescue_format());
        assert_eq!(header.kind(), Kind::Personal);
        assert_eq!(header.vault(), previous.vault());
        assert_eq!(&header.to_bytes()[4..7], &[2, 0, 3]);
        check_password(&header, pass, RAM).unwrap();
        check_recovery(&header, &recovery).unwrap();
        let via_key = open_with_recovery(&mut disk, &paths(), &recovery).unwrap();
        assert_eq!(via_key.header, header);
        for path in [paths().first, paths().second, paths().outside] {
            assert_eq!(disk.bytes(&path).unwrap(), header.to_bytes());
        }
    }
    let ordinary = created().1.header;
    assert!(!ordinary.rescue_format());
    assert_eq!(&ordinary.to_bytes()[4..7], &[1, 0, 1]);
    let team = new_team(&mut rng).unwrap();
    assert_eq!(&team.header.to_bytes()[4..7], &[1, 0, 2]);
}

#[test]
fn format_vectors() {
    let v = load(VECTORS);
    let mk = array::<32>(v["mk"]);
    let vault = array::<16>(v["vault"]);
    let segment = array::<16>(v["segment"]);
    let key = MasterKey::from_bytes_for_test(mk);
    for (name, purpose, id) in [
        ("header", Purpose::Header, vault),
        ("segment-header", Purpose::SegmentHeader, segment),
        ("segment", Purpose::Segment, segment),
        ("inbox", Purpose::Inbox, vault),
    ] {
        assert_eq!(purpose.info(&id), hex(v[format!("{name}.info").as_str()]));
        assert_eq!(
            sub_key_for_test(&key, &vault, purpose, &id).unwrap(),
            array::<32>(v[format!("{name}.key").as_str()]),
            "{name}"
        );
    }

    let typed = String::from_utf8(hex(v["password.typed"])).unwrap();
    let (unlocked, recovery) =
        new_personal_for_test(key, vault, &typed, PARAMS, RAM, &mut CountingRng(0)).unwrap();
    assert_eq!(recovery.text().as_str(), v["recovery.text"]);
    let bytes = unlocked.header.to_bytes();
    assert_eq!(bytes, hex(v["header"]));
    let inbox = unlocked.header.inbox_key().map(Vec::from);
    assert_eq!(inbox, Some(hex(v["inbox.public"])));
    assert_eq!(v["header.covered"], (bytes.len() - 32).to_string());

    // And the other way: the stored bytes open with both secrets.
    let mut disk = MemDisk::default();
    set_all(&mut disk, &hex(v["header"]));
    let by_password = open(&mut disk, &typed).unwrap();
    assert_eq!(by_password.key.bytes_for_test(), mk);
    let parsed = RecoveryKey::parse(v["recovery.text"]).unwrap();
    let by_recovery = open_with_recovery(&mut disk, &paths(), &parsed).unwrap();
    assert_eq!(by_recovery.key.bytes_for_test(), mk);
}

#[test]
fn password_is_normalised_and_long_enough() {
    assert_eq!(
        Password::new("Cafe\u{301}").bytes_for_test(),
        "Caf\u{e9}".as_bytes()
    );
    let short = |p: &str| Password::new_master(p).map(|_| ()).map_err(|e| e.kind);
    assert_eq!(short("abcdefghijk"), Err(ErrorKind::PasswordTooShort));
    assert_eq!(short("abcdefghijkl"), Ok(()));
    // Twelve code points typed, eleven characters after NFC.
    assert_eq!(
        short("abcdefghije\u{301}"),
        Err(ErrorKind::PasswordTooShort)
    );
    assert_eq!(short("一二三四五六七八九十一二"), Ok(()));
}

#[test]
fn parameter_ranges() {
    let check = |memory_kib, passes, lanes, ram| {
        Argon2Params {
            memory_kib,
            passes,
            lanes,
        }
        .check(ram)
        .is_ok()
    };
    assert!(check(65536, 3, 1, RAM));
    assert!(check(1 << 20, 16, 1, RAM));
    assert!(!check(65535, 3, 1, RAM));
    assert!(!check((1 << 20) + 1, 3, 1, RAM));
    assert!(!check(0, 3, 1, RAM));
    assert!(!check(u32::MAX, 3, 1, u64::MAX));
    assert!(!check(65536, 2, 1, RAM));
    assert!(!check(65536, 17, 1, RAM));
    assert!(!check(65536, 3, 0, RAM));
    assert!(!check(65536, 3, 2, RAM));
    // Half of physical memory.
    assert!(check(65536, 3, 1, 128 << 20));
    assert!(!check(65536, 3, 1, (128 << 20) - 2048));
    assert!(!check(65536, 3, 1, 0));
}

#[test]
fn parameters_in_a_header_are_refused_before_use() {
    let (mut disk, unlocked, _) = created();
    let good = unlocked.header.to_bytes();
    // Memory, passes and lanes of the password slot.
    for (at, value) in [(73, 0u32), (73, u32::MAX), (77, 0), (77, u32::MAX), (81, 2)] {
        let mut bad = good.clone();
        bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
        set_all(&mut disk, &bad);
        assert_eq!(
            open(&mut disk, PASSWORD).unwrap_err(),
            ErrorKind::ParamsOutOfRange,
            "offset {at}"
        );
    }
}

#[test]
fn wrong_password_and_wrong_recovery_key() {
    let (mut disk, _, recovery) = created();
    assert_eq!(
        open(&mut disk, OTHER).unwrap_err(),
        ErrorKind::WrongSecretOrDamaged
    );
    open(&mut disk, PASSWORD).unwrap();
    let (_, other) = new_personal(PASSWORD, PARAMS, RAM, &mut CountingRng(100)).unwrap();
    assert_eq!(
        open_with_recovery(&mut disk, &paths(), &other)
            .unwrap_err()
            .kind,
        ErrorKind::WrongSecretOrDamaged
    );
    open_with_recovery(&mut disk, &paths(), &recovery).unwrap();
}

#[test]
fn recovery_text_catches_mistakes() {
    let (_, _, recovery) = created();
    let text = recovery.text();
    assert_eq!(text.len(), 44);
    assert_eq!(RecoveryKey::parse(&text).unwrap().text(), text);
    let bad = |t: &str| RecoveryKey::parse(t).unwrap_err().kind == ErrorKind::BadRecoveryKey;
    for at in 0..text.len() {
        for c in ['A', 'B', 'a', '-', '1', ' '] {
            let mut t: Vec<char> = text.chars().collect();
            if t[at] == c {
                continue;
            }
            t[at] = c;
            assert!(bad(&t.iter().collect::<String>()), "{at} {c}");
        }
        assert!(bad(&text[..at]));
    }
    assert!(bad(&format!("{}A", text.as_str())));
    assert!(bad(&text.replace('-', "")));
}

/// Every byte of a header changed, in three ways. The header is in one file
/// only, so nothing else can stand in.
#[test]
fn every_byte_of_a_header_changed() {
    let (mut disk, _, recovery) = created();
    let good = disk.bytes(&paths().first).unwrap().to_vec();
    for at in 0..good.len() {
        for value in [
            good[at] ^ 1,
            good[at] ^ 0x80,
            if good[at] == 0 { 0xFF } else { 0 },
        ] {
            let mut bad = good.clone();
            bad[at] = value;
            set_all(&mut disk, &bad);
            // The recovery key costs no Argon2, and the HMAC covers both slots.
            assert!(
                open_with_recovery(&mut disk, &paths(), &recovery).is_err(),
                "byte {at} set to {value}"
            );
        }
    }
}

#[test]
fn truncated_and_extended_headers() {
    let (mut disk, _, recovery) = created();
    let good = disk.bytes(&paths().first).unwrap().to_vec();
    assert_eq!(good.len(), HEADER_LEN);
    for len in (0..good.len()).chain([HEADER_LEN + 1, HEADER_LEN + 4096]) {
        let mut bad = good.clone();
        bad.resize(len, 0);
        set_all(&mut disk, &bad);
        assert!(
            open_with_recovery(&mut disk, &paths(), &recovery).is_err(),
            "length {len}"
        );
    }
}

/// One copy from a newer version: opened with a warning, never written (§14).
/// All copies from a newer version: refused.
#[test]
fn a_newer_version_is_never_overwritten() {
    let (mut disk, unlocked, recovery) = created();
    let mut newer = unlocked.header.to_bytes();
    newer[4] = 2;
    let p = paths();
    for path in [&p.first, &p.second, &p.outside] {
        let mut disk = MemDisk::default();
        set_all(&mut disk, &unlocked.header.to_bytes());
        disk.put(path, newer.clone());
        let mut opened = open_with_recovery(&mut disk, &p, &recovery).unwrap();
        assert!(opened.copies.newer_version && !opened.copies.damaged);
        let e = change_password(
            &mut disk,
            &p,
            &mut opened,
            OTHER,
            PARAMS,
            RAM,
            &mut CountingRng(50),
        )
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::NewerVersion);
        assert_eq!(disk.bytes(path), Some(&newer[..]));
    }
    set_all(&mut disk, &newer);
    let e = open_with_recovery(&mut disk, &p, &recovery).unwrap_err();
    assert_eq!(e.kind, ErrorKind::NewerVersion);
}

#[test]
fn any_one_copy_is_enough() {
    let (disk, _, recovery) = created();
    let good = disk.bytes(&paths().first).unwrap().to_vec();
    let p = paths();
    for keep in [&p.first, &p.second, &p.outside] {
        let mut disk = MemDisk::default();
        set_all(&mut disk, &[0; HEADER_LEN]);
        disk.put(keep, good.clone());
        open_with_recovery(&mut disk, &p, &recovery).unwrap();
    }
    assert_eq!(
        open_with_recovery(&mut MemDisk::default(), &p, &recovery)
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
}

#[test]
fn the_newest_valid_copy_is_chosen() {
    let (mut disk, mut unlocked, _) = created();
    let old = unlocked.header.to_bytes();
    change_password(
        &mut disk,
        &paths(),
        &mut unlocked,
        OTHER,
        PARAMS,
        RAM,
        &mut CountingRng(50),
    )
    .unwrap();
    let new = unlocked.header.to_bytes();
    assert_eq!(unlocked.header.generation(), 2);
    for (first, second) in [(&old, &new), (&new, &old)] {
        disk.put(&paths().first, first.clone());
        disk.put(&paths().second, second.clone());
        // The older copy still opens with the older password, but the header in
        // use is the newest one under that key, and nothing is made of it.
        let mut by_old = open(&mut disk, PASSWORD).unwrap();
        assert_eq!(by_old.header.generation(), 2);
        assert!(by_old.copies.behind && by_old.copies.old_password);
        catch_up(&mut disk, &paths(), &mut by_old).unwrap();
        assert!(by_old.copies.behind);
        // With the newer one that ends.
        let mut by_new = open(&mut disk, OTHER).unwrap();
        assert_eq!(by_new.header.generation(), 2);
        assert!(by_new.copies.behind && !by_new.copies.old_password);
        catch_up(&mut disk, &paths(), &mut by_new).unwrap();
        assert!(!by_new.copies.behind);
        assert!(open(&mut disk, PASSWORD).is_err());
    }
    // A newer copy that does not verify loses to an older one that does.
    let mut forged = new.clone();
    forged[24] = 200;
    disk.put(&paths().first, forged);
    disk.put(&paths().second, old.clone());
    let opened = open(&mut disk, PASSWORD).unwrap();
    assert_eq!(opened.header.generation(), 1);
    assert!(opened.copies.damaged && opened.copies.outside_ahead);
}

/// A password change stopped or failing at each operation: some password
/// always opens, the recovery key always opens, and success means the new one.
#[test]
fn password_change_interrupted_anywhere() {
    for fault in [Fault::Once, Fault::Stop] {
        for spoil_first in [None, Some(true), Some(false)] {
            let mut n = 0;
            loop {
                let (mut disk, mut unlocked, recovery) = created();
                if let Some(first) = spoil_first {
                    let p = paths();
                    disk.put(if first { &p.first } else { &p.second }, vec![7; 10]);
                }
                disk.fail_at(n, fault);
                let done = change_password(
                    &mut disk,
                    &paths(),
                    &mut unlocked,
                    OTHER,
                    PARAMS,
                    RAM,
                    &mut CountingRng(50),
                );
                let reached = disk.operations() > n;
                disk.heal();
                open_with_recovery(&mut disk, &paths(), &recovery).unwrap();
                let new = open(&mut disk, OTHER);
                // Before anything is caught up: the old password says what it is, once
                // the change took hold anywhere.
                match open_with_password(&mut disk, &paths(), PASSWORD, RAM) {
                    Ok(old) if new.is_ok() => {
                        let copies = old.copies;
                        assert!(copies.old_password && copies.behind, "{fault:?} {n}");
                        assert!(!copies.only_outside, "{fault:?} {n}");
                    }
                    Ok(old) => assert!(!old.copies.old_password, "{fault:?} {n}"),
                    Err(_) => assert!(new.is_ok(), "{fault:?} {n}"),
                }
                if done.is_ok() {
                    assert!(new.is_ok(), "{fault:?} {n}");
                }
                match new {
                    // Once the new one was used, the old one is good for nothing.
                    Ok(mut new) => {
                        catch_up(&mut disk, &paths(), &mut new).unwrap();
                        let old = open(&mut disk, PASSWORD);
                        assert!(old.is_err(), "{fault:?} {n}");
                        assert!(open(&mut disk, OTHER).is_ok());
                    }
                    Err(_) => assert!(open(&mut disk, PASSWORD).is_ok()),
                }
                if !reached {
                    break;
                }
                n += 1;
            }
            assert!(n > 10);
        }
    }
}

/// The change was written to the vault folder, but not to the copy outside it.
#[test]
fn the_old_password_on_the_outside_copy_alone_is_told_apart() {
    let (mut disk, mut unlocked, _) = created();
    let p = paths();
    let old = unlocked.header.to_bytes();
    change_password(
        &mut disk,
        &p,
        &mut unlocked,
        OTHER,
        PARAMS,
        RAM,
        &mut CountingRng(50),
    )
    .unwrap();
    disk.put(&p.outside, old.clone());
    let new = unlocked.header.to_bytes();

    let mut by_old = open(&mut disk, PASSWORD).unwrap();
    let wanted = Copies {
        old_password: true,
        behind: true,
        ..Copies::default()
    };
    assert_eq!(by_old.copies, wanted);
    assert_eq!(by_old.header.generation(), 2);
    catch_up(&mut disk, &p, &mut by_old).unwrap();
    for (path, bytes) in [(&p.first, &new), (&p.second, &new), (&p.outside, &old)] {
        assert_eq!(disk.bytes(path), Some(&bytes[..]));
    }
    // With one of them spoiled, the other does as well.
    disk.put(&p.first, vec![7; 10]);
    let spoiled = open(&mut disk, PASSWORD).unwrap();
    assert!(spoiled.copies.damaged && spoiled.copies.old_password);

    let third = "a third invented one 03";
    change_password(
        &mut disk,
        &p,
        &mut by_old,
        third,
        PARAMS,
        RAM,
        &mut CountingRng(60),
    )
    .unwrap();
    assert!(open(&mut disk, PASSWORD).is_err());
    assert!(open(&mut disk, third).is_ok());
}

/// Newer headers in the vault folder that do not hold under the key count for nothing.
#[test]
fn another_vaults_headers_do_not_stand_in_for_the_outside_copy() {
    let (mut disk, unlocked, _) = created();
    let p = paths();
    let (mut other, _) = new_personal(OTHER, PARAMS, RAM, &mut CountingRng(100)).unwrap();
    let mut elsewhere = MemDisk::default();
    write_new(&mut elsewhere, &p, &other).unwrap();
    change_password(
        &mut elsewhere,
        &p,
        &mut other,
        OTHER,
        PARAMS,
        RAM,
        &mut CountingRng(50),
    )
    .unwrap();
    disk.put(&p.first, other.header.to_bytes());
    disk.put(&p.second, other.header.to_bytes());
    let opened = open(&mut disk, PASSWORD).unwrap();
    assert!(opened.copies.only_outside && !opened.copies.old_password);
    assert_eq!(opened.header.to_bytes(), unlocked.header.to_bytes());
}

#[test]
fn invalid_copy_is_rewritten_first_and_long_one_replaced() {
    let p = paths();
    for n in 0.. {
        let (mut disk, mut unlocked, _) = created();
        let before = disk.bytes(&p.first).unwrap().to_vec();
        disk.put(&p.second, vec![1; 5000]);
        disk.fail_at(n, Fault::Stop);
        let _ = change_password(
            &mut disk,
            &p,
            &mut unlocked,
            OTHER,
            PARAMS,
            RAM,
            &mut CountingRng(50),
        );
        // By the time the good copy is touched, the bad one has been replaced.
        if disk.bytes(&p.first).unwrap() != before {
            assert_eq!(disk.bytes(&p.second).map(<[u8]>::len), Some(HEADER_LEN));
            break;
        }
    }
}

#[test]
fn write_new_does_not_replace_a_vault() {
    let (mut disk, unlocked, _) = created();
    let e = write_new(&mut disk, &paths(), &unlocked).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Exists);
}

#[test]
fn a_copy_that_cannot_be_read_is_told_of_rather_than_a_damaged_one() {
    let team = new_team(&mut CountingRng(1)).unwrap();
    let mut whole = MemDisk::default();
    write_new(&mut whole, &paths(), &team).unwrap();
    whole.put(&paths().first, b"damaged".to_vec());
    whole.remove(&paths().outside).unwrap();
    let mut failed = 0;
    for operation in 0..8 {
        let mut disk = whole.clone();
        disk.fail_at(operation, Fault::Once);
        let key = MasterKey::from_bytes_for_test(team.key.bytes_for_test());
        if let Err(error) = open_team(&mut disk, &paths(), key) {
            assert_eq!(error.kind, ErrorKind::Io, "operation {operation}");
            failed += 1;
        }
    }
    assert!(failed > 0);
}

#[test]
fn team_vault() {
    let team = new_team(&mut CountingRng(1)).unwrap();
    assert_eq!(team.header.kind(), Kind::Team);
    let mut disk = MemDisk::default();
    write_new(&mut disk, &paths(), &team).unwrap();
    assert_eq!(
        open(&mut disk, PASSWORD).unwrap_err(),
        ErrorKind::WrongSecretOrDamaged
    );
    let wrong = MasterKey::from_bytes_for_test([3; 32]);
    assert!(open_team(&mut disk, &paths(), wrong).is_err());
    let key = MasterKey::from_bytes_for_test(team.key.bytes_for_test());
    open_team(&mut disk, &paths(), key).unwrap();
    // Personal without slots, and team with slots, are not headers.
    let mut bad = team.header.to_bytes();
    bad[6] = 1;
    assert!(Header::parse(&bad).is_err());
    let (_, personal, _) = created();
    let mut bad = personal.header.to_bytes();
    bad[6] = 2;
    assert!(Header::parse(&bad).is_err());
}

#[test]
fn debug_and_errors_hold_no_secrets() {
    let (mut disk, unlocked, recovery) = created();
    assert_eq!(format!("{:?}", unlocked.key), "MasterKey");
    assert_eq!(format!("{recovery:?}"), "RecoveryKey");
    assert_eq!(format!("{:?}", unlocked.header), "Header");
    assert_eq!(format!("{:?}", Password::new(PASSWORD)), "Password");
    assert_eq!(
        format!("{unlocked:?}"),
        "Unlocked { header: Header, key: MasterKey, copies: Copies { newer_version: false, \
         only_outside: false, outside_ahead: false, damaged: false, \
         behind: false, old_password: false, folder_behind: false, lacking: false, \
         unreadable: false } }"
    );
    let error = open_with_password(&mut disk, &paths(), OTHER, RAM).unwrap_err();
    assert_eq!(error.to_string(), "WrongSecretOrDamaged");
    assert_eq!(
        format!("{error:?}"),
        "Error { kind: WrongSecretOrDamaged, position: None }"
    );
    let _ = Disk::open(&mut disk, Path::new("vault/vault.hdr")).unwrap();
}

#[test]
fn a_short_password_opens_only_the_vault_it_was_made_for() {
    let mut disk = MemDisk::default();
    let paths = paths();
    let mut rng = CountingRng(5);
    let make = |rng: &mut CountingRng| {
        new_personal(PASSWORD, Argon2Params::MINIMUM, RAM, rng)
            .unwrap()
            .0
    };
    let (mine, other) = (make(&mut rng), make(&mut rng));
    write_new(&mut disk, &paths, &mine).unwrap();
    let short = Quick::new(&mine, "12345", RAM, &mut rng).err().unwrap();
    assert_eq!(short.kind, ErrorKind::PasswordTooShort);
    let mut quick = Quick::new(&mine, "123456", RAM, &mut rng).unwrap();
    let opened = open_with_quick(&mut disk, &paths, &quick, "123456", RAM).unwrap();
    assert_eq!(opened.key.bytes_for_test(), mine.key.bytes_for_test());
    check_quick(&mine.header, &quick, "123456", RAM).unwrap();
    for (header, typed) in [(&mine.header, "123457"), (&other.header, "123456")] {
        let wrong = check_quick(header, &quick, typed, RAM).unwrap_err();
        assert_eq!(wrong.kind, ErrorKind::WrongSecretOrDamaged);
    }
    // Any changed byte is noticed; those in front are the settings of Argon2.
    for at in [8, 30, 60, 95] {
        quick.bytes()[at] ^= 1;
        assert!(open_with_quick(&mut disk, &paths, &quick, "123456", RAM).is_err());
        quick.bytes()[at] ^= 1;
    }
    quick.bytes()[3] ^= 0x80;
    let wrong = open_with_quick(&mut disk, &paths, &quick, "123456", RAM)
        .err()
        .unwrap();
    assert_eq!(wrong.kind, ErrorKind::ParamsOutOfRange);
}
