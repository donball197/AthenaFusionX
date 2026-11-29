use super::*;

#[test]
fn required_command_survives_printf_newline_split() {
    let obj = "Execute the bounded baseline command exactly as specified: cd /r && printf '%s\n' 'A' && printf '%s\n' 'B' && pwd";
    let cmd = extract_required_command(obj).expect("command extracted");
    assert!(cmd.ends_with("&& pwd"), "truncated: {cmd:?}");
}
