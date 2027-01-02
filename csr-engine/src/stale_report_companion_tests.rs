use super::*;

#[test]
fn a_child_that_closes_stdout_and_keeps_running_is_bounded_and_reaped() {
    use std::time::{Duration, Instant};
    let sh = |script: &str| {
        Command::new("sh")
            .args(["-c", script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    // End of output, but the process runs on: text_within must not wait for it.
    let started = Instant::now();
    assert_eq!(
        text_within(
            "sh",
            &["-c", "exec >&-; sleep 5"],
            Duration::from_millis(300)
        ),
        None
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    // The helper kills and reaps its own child: nothing is left to wait for.
    let mut child = sh("exec >&-; sleep 5");
    assert!(!exited_by(
        &mut child,
        Instant::now() + Duration::from_millis(200)
    ));
    assert!(child.try_wait().unwrap().is_some(), "left a zombie");
    // A child that does exit in time is not killed.
    let mut quick = sh("exit 0");
    assert!(exited_by(
        &mut quick,
        Instant::now() + Duration::from_secs(5)
    ));
}
