use std::fs;
use std::path::{Path, PathBuf};

pub const NO_COMMENTS_RULE: &str = "comments are not allowed in Prism: the code must explain itself \
through names, types and structure. Instead of commenting, rename, extract a function or a named \
constant, introduce a type, or write a test that pins the behaviour.";

const SKIPPED_DIRS: [&str; 3] = ["target", "libjxl", ".git"];
const MAX_REPORTED: usize = 50;

pub fn deny_comments_in_build_script(paths_from_manifest: &[&str]) {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("run from build.rs"));
    let roots: Vec<PathBuf> = paths_from_manifest
        .iter()
        .map(|p| manifest.join(p).components().collect())
        .collect();
    for root in &roots {
        println!("cargo::rerun-if-changed={}", root.display());
    }
    let comments = find_comments(&roots);
    if comments.is_empty() {
        return;
    }
    println!("cargo::error={NO_COMMENTS_RULE}");
    for comment in comments.iter().take(MAX_REPORTED) {
        println!(
            "cargo::error=comment at {}:{}",
            comment.file.display(),
            comment.line
        );
    }
    if comments.len() > MAX_REPORTED {
        println!(
            "cargo::error=... and {} more",
            comments.len() - MAX_REPORTED
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Comment {
    pub file: PathBuf,
    pub line: usize,
}

pub fn find_comments(roots: &[PathBuf]) -> Vec<Comment> {
    let mut files = Vec::new();
    for root in roots {
        collect_files(root, &mut files);
    }
    files.sort();
    let mut comments = Vec::new();
    for file in files {
        let Some(syntax) = Syntax::of(&file) else {
            continue;
        };
        let Ok(source) = fs::read_to_string(&file) else {
            continue;
        };
        for line in comment_lines(&source, syntax) {
            comments.push(Comment {
                file: file.clone(),
                line,
            });
        }
    }
    comments
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) {
    if path.is_file() {
        files.push(path.to_path_buf());
        return;
    }
    let is_skipped = path
        .file_name()
        .is_some_and(|name| SKIPPED_DIRS.iter().any(|s| name == *s));
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    if is_skipped {
        return;
    }
    for entry in entries.flatten() {
        collect_files(&entry.path(), files);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    CLike,
    Toml,
    Shell,
    Python,
    Xml,
    Luau,
}

impl Syntax {
    pub fn of(path: &Path) -> Option<Self> {
        if path.file_name()? == "CMakeLists.txt" {
            return Some(Self::Shell);
        }
        let extension = path.extension()?.to_str()?;
        match extension {
            "rs" | "wgsl" | "kt" | "c" | "h" => Some(Self::CLike),
            "toml" => Some(Self::Toml),
            "sh" => Some(Self::Shell),
            "py" => Some(Self::Python),
            "xml" => Some(Self::Xml),
            "luau" | "lua" => Some(Self::Luau),
            _ => None,
        }
    }
}

pub fn comment_lines(source: &str, syntax: Syntax) -> Vec<usize> {
    let mut lines = match syntax {
        Syntax::CLike => slash_comment_lines(source),
        Syntax::Toml => hash_comment_lines(source, HashRule::Anywhere),
        Syntax::Shell => hash_comment_lines(source, HashRule::WordStart),
        Syntax::Python => hash_comment_lines(source, HashRule::Anywhere),
        Syntax::Xml => xml_comment_lines(source),
        Syntax::Luau => dash_comment_lines(source),
    };
    lines.dedup();
    lines
}

struct Cursor<'a> {
    chars: &'a [char],
    at: usize,
    line: usize,
}

impl Cursor<'_> {
    fn peek(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    fn starts_with(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(i, c)| self.peek(i) == Some(c))
    }

    fn advance(&mut self) -> Option<char> {
        let c = self.peek(0)?;
        self.at += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn advance_by(&mut self, count: usize) {
        for _ in 0..count {
            self.advance();
        }
    }

    fn previous_is_identifier(&self) -> bool {
        self.at > 0 && is_identifier_char(self.chars[self.at - 1])
    }
}

fn is_identifier_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn slash_comment_lines(source: &str) -> Vec<usize> {
    let chars: Vec<char> = source.chars().collect();
    let mut cursor = Cursor {
        chars: &chars,
        at: 0,
        line: 1,
    };
    let mut lines = Vec::new();
    while let Some(c) = cursor.peek(0) {
        if cursor.starts_with("//") {
            lines.push(cursor.line);
            while cursor.peek(0).is_some_and(|c| c != '\n') {
                cursor.advance();
            }
        } else if cursor.starts_with("/*") {
            skip_block_comment(&mut cursor, &mut lines);
        } else if let Some(hashes) = raw_string_opening(&cursor) {
            skip_raw_string(&mut cursor, hashes, &mut lines);
        } else if c == '"' {
            skip_string(&mut cursor, "\"", Escapes::Honoured, &mut lines);
        } else if c == '\'' {
            skip_char_literal_or_lifetime(&mut cursor);
        } else {
            cursor.advance();
        }
    }
    lines
}

fn skip_block_comment(cursor: &mut Cursor, lines: &mut Vec<usize>) {
    let mut depth = 0;
    while cursor.peek(0).is_some() {
        if cursor.starts_with("/*") {
            depth += 1;
            lines.push(cursor.line);
            cursor.advance_by(2);
        } else if cursor.starts_with("*/") {
            depth -= 1;
            cursor.advance_by(2);
            if depth == 0 {
                return;
            }
        } else {
            lines.push(cursor.line);
            cursor.advance();
        }
    }
}

struct RawStringOpening {
    prefix_len: usize,
    hashes: usize,
}

fn raw_string_opening(cursor: &Cursor) -> Option<RawStringOpening> {
    if cursor.previous_is_identifier() {
        return None;
    }
    let prefix_len = ["br", "cr", "r"]
        .iter()
        .find(|p| cursor.starts_with(p))?
        .len();
    let hashes = (prefix_len..)
        .take_while(|&i| cursor.peek(i) == Some('#'))
        .count();
    (cursor.peek(prefix_len + hashes) == Some('"'))
        .then_some(RawStringOpening { prefix_len, hashes })
}

fn skip_raw_string(cursor: &mut Cursor, opening: RawStringOpening, lines: &mut Vec<usize>) {
    cursor.advance_by(opening.prefix_len + opening.hashes);
    let closing: String = std::iter::once('"')
        .chain(std::iter::repeat_n('#', opening.hashes))
        .collect();
    skip_string(cursor, &closing, Escapes::Ignored, lines);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Escapes {
    Honoured,
    Ignored,
}

fn skip_string(
    cursor: &mut Cursor,
    closing: &str,
    escapes: Escapes,
    embedded_comments: &mut Vec<usize>,
) {
    cursor.advance();
    let mut at_line_start = false;
    while cursor.peek(0).is_some() && !cursor.starts_with(closing) {
        let c = cursor.advance().unwrap_or_default();
        if c == '\\' && escapes == Escapes::Honoured {
            cursor.advance();
        } else if c == '\n' {
            at_line_start = true;
        } else if at_line_start && !c.is_whitespace() {
            at_line_start = false;
            if c == '/' && cursor.peek(0) == Some('/') {
                embedded_comments.push(cursor.line);
            }
        }
    }
    cursor.advance_by(closing.chars().count());
}

fn skip_escaped_char_literal(cursor: &mut Cursor) {
    cursor.advance_by(3);
    while cursor.advance().is_some_and(|c| c != '\'') {}
}

fn skip_char_literal_or_lifetime(cursor: &mut Cursor) {
    if cursor.peek(1) == Some('\\') {
        skip_escaped_char_literal(cursor);
    } else if cursor.peek(2) == Some('\'') {
        cursor.advance_by(3);
    } else {
        cursor.advance();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HashRule {
    Anywhere,
    WordStart,
}

fn hash_comment_lines(source: &str, rule: HashRule) -> Vec<usize> {
    let mut lines = Vec::new();
    let mut open_multiline_quote: Option<&str> = None;
    for (index, line) in source.lines().enumerate() {
        let line_number = index + 1;
        let is_shebang = line_number == 1 && line.starts_with("#!");
        if is_shebang {
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut at = 0;
        while at < chars.len() {
            let rest: String = chars[at..].iter().collect();
            if let Some(quote) = open_multiline_quote {
                match rest.find(quote) {
                    Some(end) => {
                        at += rest[..end].chars().count() + 3;
                        open_multiline_quote = None;
                    }
                    None => at = chars.len(),
                }
                continue;
            }
            if let Some(quote) = ["\"\"\"", "'''"].into_iter().find(|q| rest.starts_with(q)) {
                open_multiline_quote = Some(quote);
                at += 3;
                continue;
            }
            let c = chars[at];
            if c == '"' || c == '\'' {
                at += 1;
                while at < chars.len() && chars[at] != c {
                    at += if chars[at] == '\\' { 2 } else { 1 };
                }
                at += 1;
                continue;
            }
            let starts_word = at == 0 || chars[at - 1].is_whitespace();
            if c == '#' && (rule == HashRule::Anywhere || starts_word) {
                lines.push(line_number);
                break;
            }
            at += 1;
        }
    }
    lines
}

fn long_bracket_level(cursor: &Cursor, from: usize) -> Option<usize> {
    if cursor.peek(from) != Some('[') {
        return None;
    }
    let level = (from + 1..)
        .take_while(|&i| cursor.peek(i) == Some('='))
        .count();
    (cursor.peek(from + 1 + level) == Some('[')).then_some(level)
}

fn skip_long_bracket(cursor: &mut Cursor, level: usize, lines: Option<&mut Vec<usize>>) {
    let closing: String = std::iter::once(']')
        .chain(std::iter::repeat_n('=', level))
        .chain(std::iter::once(']'))
        .collect();
    cursor.advance_by(level + 2);
    let mut lines = lines;
    while cursor.peek(0).is_some() && !cursor.starts_with(&closing) {
        if let Some(lines) = lines.as_deref_mut() {
            lines.push(cursor.line);
        }
        cursor.advance();
    }
    cursor.advance_by(closing.chars().count());
}

const LUAU_DIRECTIVE_OPENING: &str = "--!";

fn luau_directive_length(cursor: &Cursor) -> Option<usize> {
    if !cursor.starts_with(LUAU_DIRECTIVE_OPENING) {
        return None;
    }
    let opening = LUAU_DIRECTIVE_OPENING.chars().count();
    let word = (opening..)
        .take_while(|&i| cursor.peek(i).is_some_and(|c| c.is_ascii_alphabetic()))
        .count();
    let ends_the_token = cursor.peek(opening + word).is_none_or(char::is_whitespace);
    (word > 0 && ends_the_token).then_some(opening + word)
}

fn dash_comment_lines(source: &str) -> Vec<usize> {
    let chars: Vec<char> = source.chars().collect();
    let mut cursor = Cursor {
        chars: &chars,
        at: 0,
        line: 1,
    };
    let mut lines = Vec::new();
    while let Some(c) = cursor.peek(0) {
        if let Some(directive) = luau_directive_length(&cursor) {
            cursor.advance_by(directive);
        } else if cursor.starts_with("--") {
            lines.push(cursor.line);
            match long_bracket_level(&cursor, 2) {
                Some(level) => {
                    cursor.advance_by(2);
                    skip_long_bracket(&mut cursor, level, Some(&mut lines));
                }
                None => {
                    while cursor.peek(0).is_some_and(|c| c != '\n') {
                        cursor.advance();
                    }
                }
            }
        } else if let Some(level) = long_bracket_level(&cursor, 0) {
            skip_long_bracket(&mut cursor, level, None);
        } else if c == '`' {
            skip_interpolated_string(&mut cursor);
        } else if c == '"' || c == '\'' {
            skip_string(
                &mut cursor,
                &c.to_string(),
                Escapes::Honoured,
                &mut Vec::new(),
            );
        } else {
            cursor.advance();
        }
    }
    lines
}

fn skip_interpolated_string(cursor: &mut Cursor) {
    cursor.advance();
    while let Some(c) = cursor.advance() {
        match c {
            '\\' => {
                cursor.advance();
            }
            '`' => return,
            '{' => skip_interpolation(cursor),
            _ => {}
        }
    }
}

fn skip_interpolation(cursor: &mut Cursor) {
    let mut depth = 1;
    while let Some(c) = cursor.peek(0) {
        match c {
            '`' => skip_interpolated_string(cursor),
            '"' | '\'' => skip_string(cursor, &c.to_string(), Escapes::Honoured, &mut Vec::new()),
            _ => {
                cursor.advance();
                depth += match c {
                    '{' => 1,
                    '}' => -1,
                    _ => 0,
                };
                if depth == 0 {
                    return;
                }
            }
        }
    }
}

fn xml_comment_lines(source: &str) -> Vec<usize> {
    let line_of = |offset: usize| source[..offset].matches('\n').count() + 1;
    let mut lines = Vec::new();
    let mut rest_from = 0;
    while let Some(start) = source[rest_from..].find("<!--").map(|i| i + rest_from) {
        let end = source[start..]
            .find("-->")
            .map_or(source.len(), |i| start + i + 3);
        lines.extend(line_of(start)..=line_of(end));
        rest_from = end;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slash(source: &str) -> Vec<usize> {
        comment_lines(source, Syntax::CLike)
    }

    #[test]
    fn finds_line_doc_and_block_comments() {
        assert_eq!(
            slash("a\n// x\n/// y\n//! z\nb /* c\nd */ e\n"),
            vec![2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn nested_block_comments_end_at_the_outer_close() {
        assert_eq!(slash("/* /* */ still */\ncode\n"), vec![1]);
    }

    #[test]
    fn slashes_inside_strings_and_chars_are_code() {
        assert_eq!(
            slash(
                "let u = \"https://x\";\nlet c = '/';\nlet b = '\\\\'; let q = '\\'';\nlet e = \"\\\"//\";\n"
            ),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn lifetimes_do_not_open_char_literals() {
        assert_eq!(slash("fn f<'a>(x: &'a str) {}\n// c\n"), vec![2]);
    }

    #[test]
    fn strings_hide_slashes_except_shader_line_comments() {
        let source = "let s = r#\"a // \"b\" \"#;\nlet w = r\"\n  // shader note\n  x\";\nlet r#type = 1;\nconst S: &str = \"\n// wgsl\nx\";\n";
        assert_eq!(slash(source), vec![3, 7]);
    }

    #[test]
    fn toml_hash_outside_strings_is_a_comment() {
        let source = "a = \"#x\" # c\n# d\nb = '''\n# kept\n'''\n";
        assert_eq!(comment_lines(source, Syntax::Toml), vec![1, 2]);
    }

    #[test]
    fn xml_comments_cover_every_line_they_span() {
        let source = "<a>\n<!-- one\ntwo -->\n<b/>\n";
        assert_eq!(comment_lines(source, Syntax::Xml), vec![2, 3]);
    }

    #[test]
    fn luau_dashes_outside_strings_are_comments_and_long_ones_cover_every_line() {
        let source = "--!strict\nlocal a = 1 -- c\nlocal s = \"--x\" .. '--y' .. `--{z}`\nlocal l = [==[\n-- kept\n]==]\n--[[ one\ntwo ]] b()\nlocal n = 2 - -1\n";
        assert_eq!(
            comment_lines(source, Syntax::Luau),
            vec![2, 7, 8],
            "the first line's mode directive is not a comment"
        );
    }

    #[test]
    fn only_a_luau_directive_token_is_exempt_and_the_rest_of_its_line_is_checked() {
        let source = "--!strict\n--!native -- c\nlocal a = 1 --!strict\n--! strict\n--!strict-ish\nlocal b = 2 --!optimize x\n";
        assert_eq!(comment_lines(source, Syntax::Luau), vec![2, 4, 5]);
    }

    #[test]
    fn a_backtick_inside_an_interpolation_does_not_end_the_string() {
        let source = "local s = `a {f(`--{b}`, { k = \"}\" })} --c`\nlocal t = 1 -- d\n";
        assert_eq!(comment_lines(source, Syntax::Luau), vec![2]);
    }

    #[test]
    fn python_hash_outside_strings_is_a_comment_anywhere_on_its_line() {
        let source = "x = 1# c\n# d\ny = \"#not\" + '#not'\nz = f\"{d['#']}\"  # e\n";
        assert_eq!(comment_lines(source, Syntax::Python), vec![1, 2, 4]);
    }

    #[test]
    fn a_python_shebang_is_allowed_on_the_first_line_only() {
        let source = "#!/usr/bin/env python3\nx = 1\n#!/not/a/shebang\n";
        assert_eq!(comment_lines(source, Syntax::Python), vec![3]);
    }

    #[test]
    fn a_python_docstring_is_a_string_and_a_hash_inside_it_is_not_a_comment() {
        let source = "\"\"\"Usage:\n  run it  # with flags\n\"\"\"\ndef f():\n    '''one # line'''\n    return 1  # c\n";
        assert_eq!(comment_lines(source, Syntax::Python), vec![6]);
    }

    #[test]
    fn shell_hash_counts_only_at_word_start_and_skips_shebang() {
        let source = "#!/bin/bash\necho ${#x} $#\n  # c\nx=1 # d\n";
        assert_eq!(comment_lines(source, Syntax::Shell), vec![3, 4]);
    }
}
