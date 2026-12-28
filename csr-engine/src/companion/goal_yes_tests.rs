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
fn a_yes_can_be_taken_back_and_only_a_yes() {
    let (_home, db, goal) = store();
    let at = |g: &Goal| (g.feedback.clone(), g.shared, g.revision);
    let no = db.goal_feedback("room", goal.id, goal.revision, Feedback::Reopen);
    assert_eq!(no.unwrap_err().to_string(), "goal is not accepted");
    let yes = db
        .goal_feedback("room", goal.id, goal.revision, Feedback::Share)
        .unwrap();
    assert_eq!(at(&yes), ("accepted".into(), true, 2));
    let open = db
        .goal_feedback("room", goal.id, yes.revision, Feedback::Reopen)
        .unwrap();
    assert_eq!(at(&open), ("candidate".into(), false, 3));
    assert_eq!(open.check_rev, goal.check_rev, "its check stands");
    let gone = db
        .goal_feedback("room", goal.id, open.revision, Feedback::Reject)
        .unwrap();
    let no = db.goal_feedback("room", goal.id, gone.revision, Feedback::Reopen);
    assert_eq!(no.unwrap_err().to_string(), "goal was rejected");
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

#[test]
fn a_later_press_is_not_ended_by_the_word_on_an_earlier_one() {
    let (_home, _db, goal) = store();
    let mut answers = Answers::default();
    let mut goals = vec![goal.clone()];
    let (jobs, _waiting) = channel();
    let (out, said) = channel();
    answers.line = Some((jobs, said));
    let job = |answer| {
        Ok(Job {
            keep: PathBuf::new(),
            root: PathBuf::new(),
            room: "room".into(),
            scope: "project".into(),
            id: goal.id,
            revision: goal.revision,
            answer,
        })
    };
    assert!(!answers.settle(&mut goals));
    answers.give(job(Answer::Accept), goal.id, goal.revision, Answer::Accept);
    assert!(answers.row(&goals[0]).accepted);
    answers.give(job(Answer::Undo), goal.id, goal.revision, Answer::Undo);
    let word = |turn, goal| Said { id: 1, turn, goal };
    let yes = Goal {
        feedback: "accepted".into(),
        revision: 2,
        ..goal.clone()
    };
    out.send(word(1, Ok(yes))).unwrap();
    assert!(answers.settle(&mut goals));
    assert!(!answers.row(&goals[0]).accepted, "the undo still stands");
    out.send(word(2, Err("The store is busy.".into()))).unwrap();
    assert!(answers.settle(&mut goals));
    let row = answers.row(&goals[0]);
    assert!(row.accepted, "back to what the store says");
    // The goal moved on since that press, so its reason is not kept beside a new state.
    assert_eq!(row.failed, None);
    // The writer is gone: a waiting answer says so.
    answers.give(job(Answer::Undo), goal.id, 2, Answer::Undo);
    drop(out);
    assert!(answers.settle(&mut goals));
    assert_eq!(answers.row(&goals[0]).failed, Some("The write stopped."));
}
