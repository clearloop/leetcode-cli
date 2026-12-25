use leetcode_cli::Config;
use std::fs;

const CONFIG: &str = r#"# my notes
[code]
editor = 'vim'
lang = 'rust'

[cookies]
csrf = ''
session = ''
site = 'leetcode.com'

[storage]
code = 'code'
root = '~/.leetcode'
"#;

/// One test: `set_var` is process-wide, so splitting these would race.
#[test]
fn persisting_the_language_changes_nothing_else_in_the_file() {
    let home = std::env::temp_dir().join(format!("leetcode-cli-test-{}", std::process::id()));
    let path = home.join(".leetcode/leetcode.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, CONFIG).unwrap();
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("EDITOR", "nano");
        std::env::set_var("LEETCODE_CSRF", "secret-csrf");
        std::env::set_var("LEETCODE_SESSION", "secret-session");
    }

    Config::persist_lang("python3").unwrap();

    let written = fs::read_to_string(&path).unwrap();
    fs::remove_dir_all(&home).unwrap();
    assert_eq!(written, CONFIG.replace("'rust'", "\"python3\""));
}
