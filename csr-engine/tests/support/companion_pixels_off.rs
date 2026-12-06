use super::*;

#[test]
fn disabling_pixels_keeps_text_strips_even_in_kitty() {
    let (_home, paths) = bare_home();
    let out = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .env("HOME", paths.home)
        .env("TERM_PROGRAM", "kitty")
        .env("CSR_COMPANION_PIXELS", "0")
        .args([
            "companion",
            "pane",
            "--repo",
            args("main", 46, 30).repo.to_str().unwrap(),
            "--sid",
            "sess-now",
            "--frame",
            "--cols",
            "46",
            "--rows",
            "30",
            "--now",
            "1792320000",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let actual = String::from_utf8(out.stdout).unwrap();
    assert!(!actual.contains("\x1b_G"));
    assert!(actual.contains("What if a frame failed"));
    assert!(actual.contains("of the week left") && actual.contains("v usage"));
    assert_eq!(actual, golden(fixture().join("main-46x30.txt"), &actual));
}
