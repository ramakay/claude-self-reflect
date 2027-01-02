use super::*;
use crate::bridge::goals::store::Proposal;

fn store() -> (tempfile::TempDir, BridgeStore, Goal) {
    let home = tempfile::tempdir().unwrap();
    let db = BridgeStore::open(&default_path(&home.path().join("keep"))).unwrap();
    let goal = db
        .propose_goal(
            "room",
            &Proposal {
                scope: "project",
                title: "A goal",
                actor: "Charter",
                origin: "Charter",
                alias: "a",
                shared: false,
                candidate: true,
                criterion: "",
            },
        )
        .unwrap();
    (home, db, goal)
}

#[test]
fn a_stale_revision_is_read_again_once() {
    let (_home, db, goal) = store();
    let holds = |answer: Answer| move |g: &Goal| answer.holds(g);
    let again = |revision, answer: Answer| {
        let at = (goal.id, revision);
        db.goal_feedback_again("room", at, answer.feedback(), holds(answer))
    };
    let yes = again(99, Answer::Accept).unwrap();
    assert_eq!((yes.feedback.as_str(), yes.revision), ("accepted", 2));
    // Said already: nothing is written, and it is no error.
    assert_eq!(again(1, Answer::Accept).unwrap().revision, 2);
    assert_eq!(again(1, Answer::Undo).unwrap().revision, 3);
    assert_eq!(again(3, Answer::Undo).unwrap().revision, 3);
    // Every other refusal is passed on.
    again(3, Answer::Reject).unwrap();
    let no = again(4, Answer::Accept).unwrap_err();
    assert_eq!(words(&no), "This goal was rejected.");
}
