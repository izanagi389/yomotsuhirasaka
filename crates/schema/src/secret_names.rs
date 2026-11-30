//! フックの秘密の名前の決まり（04-hooks.md）。テンプレートの検査と、秘密の登録の両方で使う。

/// 名前の長さの上限。
pub const MAX_NAME_CHARS: usize = 64;

/// 名前として正しいか（英字で始まる、英数字と `_`）。
pub fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME_CHARS
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
