use super::department_service::normalize_department;

#[test]
fn department_normalizes_name_and_code() {
    let (name, code) = normalize_department("  Human \t Resources  ", " hr ").unwrap();
    assert_eq!(name, "Human Resources");
    assert_eq!(code, "hr");
}

#[test]
fn department_rejects_blank_overlong_and_control_character_inputs() {
    for (name, code) in [
        (" ".into(), "HR".into()),
        ("HR".into(), " ".into()),
        ("a".repeat(256), "HR".into()),
        ("HR".into(), "a".repeat(51)),
        ("HR\0".into(), "HR".into()),
        ("HR".into(), "H\nR".into()),
    ] {
        assert!(normalize_department(&name, &code).is_err());
    }
    assert!(normalize_department(&"é".repeat(255), &"A".repeat(50)).is_ok());
}
