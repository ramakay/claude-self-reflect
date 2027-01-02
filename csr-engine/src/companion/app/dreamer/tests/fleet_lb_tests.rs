use super::*;

#[test]
fn no_bridge_path_is_byte_identical_across_all_prompts() {
    let seen = vec!["What if A? — Title A".to_string()];
    let known = vec!["What if B? — Title B".to_string()];
    let asked = vec!["keep it simple".to_string()];
    let threads = vec![("k1".to_string(), "thread text".to_string())];

    assert_eq!(
        dream_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", &threads, None),
        dream_prompt(BRIEF, &seen, &known, &asked, "", &threads)
    );
    assert_eq!(
        dream_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", &threads, Some("   \n")),
        dream_prompt(BRIEF, &seen, &known, &asked, "", &threads)
    );
    assert_eq!(
        neon_dream_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", &threads, None),
        neon_dream_prompt(BRIEF, &seen, &known, &asked, "", &threads)
    );
    assert_eq!(
        what_if_prompt_with_fleet(BRIEF, &seen, &known, &asked, "", None),
        what_if_prompt(BRIEF, &seen, &known, &asked, "")
    );
    assert_eq!(with_fleet_orders(YSK_PROMPT, ""), YSK_PROMPT);
    assert_eq!(with_fleet_orders(YSK_PROMPT, "  \t\n "), YSK_PROMPT);
}
