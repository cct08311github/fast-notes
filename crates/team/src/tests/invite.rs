use fastnotes_core::id::Id;
use fastnotes_vault::env::{CountingRng, SystemRng};

use super::{keys, mark, spoiled};
use crate::invite::{Invite, Request};

#[test]
fn a_code_is_read_back() {
    let space = Id([0xA5; 16]);
    let invite = Invite::new(space, &mut CountingRng::default()).unwrap();
    let text = invite.text();
    assert_eq!(text.len(), 80 + 15);
    assert!(text.split('-').all(|group| group.len() == 5));
    let spaced = text.to_lowercase().replace('-', " \n");
    for text in [text.as_str(), &spaced] {
        let read = Invite::parse(text).unwrap();
        assert_eq!((read.space, read.id), (space, invite.id));
        assert_eq!(read.stored(), invite.stored());
    }
    for at in 0..text.len() {
        let mut wrong = text.as_bytes().to_vec();
        if wrong[at] != b'-' {
            wrong[at] = if wrong[at] == b'A' { b'B' } else { b'A' };
            assert!(Invite::parse(std::str::from_utf8(&wrong).unwrap()).is_none());
        }
        assert!(Invite::parse(&text[..at]).is_none());
    }
    for wrong in ["", "陳", "1", &format!("{}A", *text), &text.repeat(9)] {
        assert!(Invite::parse(wrong).is_none());
    }
}

#[test]
fn only_the_one_who_asked_is_let_in() {
    let mut rng = CountingRng::default();
    let invite = Invite::new(Id([1; 16]), &mut rng).unwrap();
    let keys = crate::seat::SeatKeys::random(&mut rng).unwrap();
    let owner = [3; 32];
    let file = invite.request(&owner, &keys, "陳", &mut rng).unwrap();
    assert_eq!(mark(&file), "24fe24280ce10927");
    let asked = Request {
        keys: keys.public(),
        name: "陳".into(),
    };
    assert_eq!(invite.read(&owner, &file), Ok(asked.clone()));
    // For another owner, or by someone who does not have the code.
    assert!(invite.read(&[4; 32], &file).is_err());
    let password = Invite::new(invite.space, &mut SystemRng).unwrap().stored();
    let other = Invite::from_stored(invite.space, invite.id, password);
    assert!(other.read(&owner, &file).is_err());
    for bad in spoiled(&file) {
        assert!(invite.read(&owner, &bad).is_err());
    }
    for name in ["", &"x".repeat(1025)] {
        assert!(invite.request(&owner, &keys, name, &mut rng).is_err());
    }

    let words = invite.words(&owner, &asked.keys);
    assert_eq!(words.len(), 16 + 3);
    assert_ne!(words, invite.words(&[4; 32], &asked.keys));
    assert_ne!(words, invite.words(&owner, &super::keys().public()));
}

#[test]
fn keys_that_keep_no_secret_are_refused() {
    let mut public = keys().public();
    assert!(public.sound());
    public.sealing = [0; 32];
    assert!(!public.sound());
    let mut public = keys().public();
    // The neutral point: a signature for it fits many messages.
    public.signing = [0; 32];
    public.signing[0] = 1;
    assert!(!public.sound());
}
