//! 画面を持たない処理。解析・編集・テンプレート・コンパイルを、画面から切り離して持つ。

pub mod diagnostics;
pub mod document;
pub mod encoding;
pub mod engine;
pub mod index;
pub mod lexer;
pub mod project;
pub mod punctuation;
pub mod rules;
pub mod template;
pub mod texlog;
