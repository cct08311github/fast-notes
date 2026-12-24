//! The permission table of `docs/work.md` section 4.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use fastnotes_work::permit::{permit, Deed, Denied, Standing, Thing};

// ANN is assignee or creator as given; BOB is someone else.
#[test]
fn every_row_of_the_table() {
    use Deed::*;
    use Denied::*;
    let task = |assignee, creator| Thing::Task { assignee, creator };
    let minute = |recorder| Thing::Minute { recorder };
    let (ann, bob) = (Some(ANN), Some(BOB));
    let cases = [
        (Change, task(ann, bob), Ok(())),
        (Change, task(bob, ann), Err(NotAssignee)),
        (Change, task(bob, bob), Err(NotAssignee)),
        (Change, task(None, ann), Err(NoAssignee)),
        (Change, task(ann, None), Err(NoCreator)),
        (Delete, task(bob, ann), Ok(())),
        (Delete, task(ann, bob), Err(NotCreator)),
        (Delete, task(None, ann), Err(NoAssignee)),
        (Delete, task(ann, None), Err(NoCreator)),
        (Change, minute(ann), Ok(())),
        (Delete, minute(ann), Ok(())),
        (Change, minute(bob), Err(NotRecorder)),
        (Delete, minute(bob), Err(NotRecorder)),
        (Change, minute(None), Err(NoRecorder)),
        (Delete, minute(None), Err(NoRecorder)),
    ];
    for (deed, thing, expected) in cases {
        let found = permit(deed, thing, ANN, Standing::Member);
        assert_eq!(found, expected, "{deed:?} {thing:?}");
        // The manager and the owner of a vault may do all of it.
        assert_eq!(permit(deed, thing, ANN, Standing::Manager), Ok(()));
        assert_eq!(permit(deed, thing, ANN, Standing::Owner), Ok(()));
        assert_eq!(permit(deed, thing, ANN, Standing::Left), Err(Left));
        assert_eq!(permit(deed, thing, ANN, Standing::Unknown), Err(Unknown));
    }
}
