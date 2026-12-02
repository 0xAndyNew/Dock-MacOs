use macdock::platform::recycle_bin::is_protected_system_path;

#[test]
fn protected_system_paths_are_blocked_from_trash() {
    assert!(is_protected_system_path(r"C:\"));
    assert!(is_protected_system_path(r"D:\"));
    assert!(is_protected_system_path(r"C:\Windows"));
    assert!(is_protected_system_path(r"C:\Windows\System32"));
    assert!(is_protected_system_path(r"C:\Program Files"));
    assert!(is_protected_system_path(r"C:\Program Files (x86)"));
    assert!(is_protected_system_path(r"C:\ProgramData"));
    assert!(is_protected_system_path(r"C:\Users"));
    assert!(is_protected_system_path(r"\\server\share"));
    assert!(is_protected_system_path(""));

    // Regular user files and subfolders remain allowed
    assert!(!is_protected_system_path(
        r"C:\Users\Demo\Desktop\example.txt"
    ));
    assert!(!is_protected_system_path(r"D:\Projects\temp_file.zip"));
}
