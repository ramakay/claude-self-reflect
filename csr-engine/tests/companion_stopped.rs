//! `CSR_NO_DREAMING` stops dreams, and the terminal pane (a separate process that herdr starts)
//! says so. The app writes the fact into the session's usage file; the pane reads it back as
//! `claude_fields.dreams_stopped`. No test sets process env.

#[test]
fn a_notice_that_only_starts_like_the_stopped_words_is_not_one() {
    use csr_engine::companion::dreams::{says_stopped, status_words, stopped_words};
    let other = "Dreams are stopped. Example";
    assert!(!says_stopped(&Some(other.into())));
    assert_eq!(status_words(other, false), other);
    for row_on in [true, false] {
        let words = stopped_words(row_on);
        assert!(says_stopped(&Some(words.clone())));
        // Under the headline or the tag the head is not said twice. Over a dream it stays.
        assert!(!status_words(&words, false).contains("Dreams are stopped."));
        assert_eq!(status_words(&words, true), words);
    }
}
