use macdock::config::SpotlightHotkey;
use macdock::platform::search_index::{eval_math_expression, fold_vietnamese, fuzzy_score};

#[test]
fn vietnamese_folding_and_fuzzy_matching() {
    assert_eq!(
        fold_vietnamese("Báo cáo Tài chính 2026.xlsx"),
        "bao cao tai chinh 2026.xlsx"
    );
    assert_eq!(fold_vietnamese("Cài đặt Hệ thống"), "cai dat he thong");
    assert_eq!(fold_vietnamese("Đơn đặt hàng"), "don dat hang");

    let s_exact = fuzzy_score("chrome", "chrome", "").expect("exact should match");
    let s_prefix = fuzzy_score("chr", "chrome", "").expect("prefix should match");
    let s_sub = fuzzy_score("rom", "chrome", "").expect("substring should match");
    assert!(s_exact > s_prefix);
    assert!(s_prefix > s_sub);

    // Acronym match: "vsc" -> "visual studio code"
    assert!(fuzzy_score("vsc", "visual studio code", "").is_some());

    // Multi-word Vietnamese diacritic-insensitive match
    let name = fold_vietnamese("Báo cáo doanh thu quý 4.docx");
    assert!(fuzzy_score("bao cao quy", &name, "").is_some());
}

#[test]
fn calculator_expression_evaluation() {
    assert_eq!(eval_math_expression("250000 * 12").as_deref(), Some("3000000"));
    assert_eq!(eval_math_expression("(15 + 5) / 4").as_deref(), Some("5"));
    assert_eq!(eval_math_expression("2 ^ 10").as_deref(), Some("1024"));
    assert_eq!(eval_math_expression("10 / 4").as_deref(), Some("2.5"));
    // Division by zero must safely return None
    assert_eq!(eval_math_expression("10 / 0"), None);
    // Plain numbers without operator should not hijack file search
    assert_eq!(eval_math_expression("2026"), None);
}

#[test]
fn spotlight_hotkey_display_labels() {
    assert_eq!(SpotlightHotkey::alt_space().display_label(), "Alt + Space");
    assert_eq!(SpotlightHotkey::ctrl_space().display_label(), "Ctrl + Space");
    assert_eq!(
        SpotlightHotkey::ctrl_alt_space().display_label(),
        "Ctrl + Alt + Space"
    );
    let custom = SpotlightHotkey {
        ctrl: true,
        alt: false,
        shift: true,
        win: false,
        vk_code: 0x4B, // 'K'
    };
    assert_eq!(custom.display_label(), "Ctrl + Shift + K");
}
