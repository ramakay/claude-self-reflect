use super::*;

#[test]
fn a_tool_input_field_named_as_a_secret_loses_its_value_in_the_mirror() {
    let value = "aB3dE5gH7jK9mN1pQ3rS5tU7";
    let row = format!(
        r#"{{"n":1,"input":{{"client_secret" : "{value}","list":{{"token":["{value}"]}},"note":"{value}","designToken":"color-blue-500"}}}}"#
    );
    let out = String::from_utf8(scrub_line(row.as_bytes()).into_owned()).unwrap();
    let field = format!(r#""client_secret" : "{value}""#);
    let gone = r#""client_secret" : "[secret redacted: named_secret]""#;
    assert_eq!(out, row.replace(&field, gone));
}
